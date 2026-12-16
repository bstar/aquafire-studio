//! The Aquafire Studio engine.
//!
//! Every change to a song goes through [`Engine::execute`] with a [`Command`]. Buttons,
//! hotkeys and the assistant all use the same commands, so all of them are undoable and the
//! assistant can do anything the UI can. Commands are serde enums: the assistant sends them as
//! JSON (`{"cmd":"set_tempo","bpm":121}`).
//!
//! The audio thread never touches the engine. It reads a [`render::RenderState`] snapshot (swapped
//! atomically after each change) and the lock-free [`render::Transport`].

pub mod bounce;
mod eq;
pub mod master;
pub mod tape;
pub mod focus;
pub mod instrument;
pub mod live;
pub use project::albums;
pub mod midi;
pub mod record;
pub mod render;
pub mod strip;
pub mod tone;
mod reamp;
mod grade;

use arc_swap::ArcSwap;
use render::{RenderState, RenderTrack, Transport};
use serde::{Deserialize, Serialize};
use aquafire_studio_analysis as an;
use an::drums;
use aquafire_studio_model::{Clip, Midi, Note, Role, Section, Snap, Song, Source, Stack, SyncMode, SyncReport, Take, Track, clip_edit, fmt_position, same_line};
use aquafire_studio_project::{self as project, Audio};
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
    Model(#[from] aquafire_studio_model::Error),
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

/// One point of a volume ride: where, and the level there in dB on top of the fader.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RidePoint {
    pub at: Pos,
    pub db: f32,
}

impl From<f64> for Pos {
    fn from(bar: f64) -> Pos {
        Pos::Bar(bar)
    }
}

/// Whether a place to go to is "bar 0": the song's first sample, wherever bar 1 is.
fn is_very_start(pos: &Pos) -> bool {
    matches!(pos, Pos::Bar(b) if *b == 0.0)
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

/// A written drum hit, by where it is: bar position (1-based, fractional) and drum.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NoteAt {
    pub bar: f64,
    pub key: u8,
}

/// A drum hit to write.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NoteIn {
    pub bar: f64,
    pub key: u8,
    #[serde(default = "default_vel")]
    pub vel: u8,
    #[serde(default)]
    pub nudge_ms: f32,
    /// Seconds after the hit that a hand stops the drum; 0 lets it ring. On a keyboard track:
    /// how long the key is held (0: half a beat).
    #[serde(default, alias = "len_s")]
    pub stop_s: f64,
}

fn default_vel() -> u8 {
    100
}

/// Two written hits closer than this are the same place (seconds).
const SAME_NOTE_S: f64 = 0.002;

/// Everything that can be done to a song. The doc comments are shown to the assistant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Import a stem zip as a new song and open it. `path` must be one of the listed zips;
    /// `album` is the album it joins (the open song's album when left out). A song that is
    /// already in the library is not imported again: open it.
    ImportZip {
        path: PathBuf,
        #[serde(default)]
        album: Option<String>,
    },
    /// Open a song: its folder, or its name ("Second Song").
    OpenSong { path: PathBuf },
    /// Open the next song on the open song's album.
    NextSong,
    /// Open the song before the open one on its album.
    PreviousSong,
    /// Start a new, empty album.
    NewAlbum { name: String },
    /// Give an album another name.
    RenameAlbum { album: String, name: String },
    /// Remove an album that holds no songs.
    DeleteAlbum { album: String },
    /// Put a song on an album (its own when left out) at a place in it (1 is first; the end
    /// when left out). Nothing moves on disk.
    MoveSong {
        song: String,
        #[serde(default)]
        album: Option<String>,
        #[serde(default)]
        position: Option<usize>,
    },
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
    /// A track's volume rides (automation): its level changing through the song, on top of its
    /// fader. `points` replaces all of them (none: no rides). Between two points the level
    /// moves in a straight line; before the first and after the last it holds. −60 dB is
    /// silence, +12 the most. `stroke`: edits with the same number join into one undo step.
    SetRides {
        track: String,
        points: Vec<RidePoint>,
        #[serde(default)]
        stroke: Option<u64>,
    },
    /// One ride on a stretch of a track, leaving the rest as it was: from `from_db` (left out:
    /// the level it has there) to `to_db`. A fade out is `to_db` −60; a part pulled down for a
    /// section is the same level at both ends.
    RideVolume {
        track: String,
        from: Pos,
        to: Pos,
        #[serde(default)]
        from_db: Option<f32>,
        to_db: f32,
    },
    /// A reverb swell (or a drying up) on a stretch of an audio track: how much of it goes to
    /// the song's reverb moves from `from_db` (left out: what it is there) to `to_db`, dB on
    /// top of its send (0 = the send as set, up to +24; −60 shuts it), and holds after. The
    /// track needs a reverb send.
    RideSend {
        track: String,
        from: Pos,
        to: Pos,
        #[serde(default)]
        from_db: Option<f32>,
        to_db: f32,
    },
    /// A track's whole send line: the points replace every one it had; none clears it.
    SetSendRides { track: String, points: Vec<RidePoint> },
    /// A track's compressor, after its EQ and before its fader: evens out loud and soft.
    SetCompressor {
        track: String,
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        threshold_db: Option<f32>,
        #[serde(default)]
        ratio: Option<f32>,
        #[serde(default)]
        attack_ms: Option<f32>,
        #[serde(default)]
        release_ms: Option<f32>,
        #[serde(default)]
        makeup_db: Option<f32>,
    },
    /// How much of a track goes to the song's reverb, dB (−40 to +6); `db` left out: none.
    SetSend {
        track: String,
        #[serde(default)]
        db: Option<f32>,
    },
    /// A track's de-esser: turns its "s" and "sh" sounds down, after its compressor. Only
    /// the sound above `freq_hz` (3000 to 10000; 6000 at first) is turned down, by up to
    /// `amount_db` (1 to 18; 8 at first), and only while that top is most of the sound, so
    /// it works the same however loud the track is. `on` false takes it off; anything else
    /// puts it on and changes only what is given.
    SetDeEsser {
        track: String,
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        freq_hz: Option<f32>,
        #[serde(default)]
        amount_db: Option<f32>,
    },
    /// A track's gate: turns it down while it is quiet, between its EQ and its compressor,
    /// so the room and hiss between phrases are not brought up with the singing. Under
    /// `threshold_db` (peak level, -80 to -10; -45 at first) the track goes down two dB for
    /// each dB it is under, by `range_db` at most (3 to 40; 15 at first). `on` false takes
    /// it off; anything else puts it on and changes only what is given.
    SetGate {
        track: String,
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        threshold_db: Option<f32>,
        #[serde(default)]
        range_db: Option<f32>,
    },
    /// A track's echo: repeats in time with the song, after its compressor and before its
    /// spread and reverb send. `on` false takes it off; anything else puts it on and changes
    /// only what is given. `beats` between repeats (0.0625 to 4; 0.5 = an eighth), `feedback`
    /// 0 to 0.9, `level_db` −40 to 0 (the first repeat beside the track), `high_cut_hz` 500
    /// to 16000. `stereo` true sends the repeats from side to side (left first), false down
    /// the middle.
    SetEcho {
        track: String,
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        beats: Option<f64>,
        #[serde(default)]
        feedback: Option<f32>,
        #[serde(default)]
        level_db: Option<f32>,
        #[serde(default)]
        high_cut_hz: Option<f32>,
        #[serde(default)]
        stereo: Option<bool>,
    },
    /// How wide a track is made, 0 (as it is) to 100 percent: its sides come up and a mono
    /// sound gets width, adding up to the same sound in mono.
    SetSpread {
        track: String,
        percent: f32,
    },
    /// The song's reverb, which every track's send feeds: `kind` room, plate, hall, chamber or
    /// gated; `decay_s` 0.2–8; `predelay_ms` 0–120; `tone` 0 dark … 1 bright; `level_db` its
    /// return level.
    SetReverb {
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        decay_s: Option<f32>,
        #[serde(default)]
        predelay_ms: Option<f32>,
        #[serde(default)]
        tone: Option<f32>,
        #[serde(default)]
        level_db: Option<f32>,
    },
    /// Set a track's left/right position: −1 hard left, 0 centre, +1 hard right.
    SetPan { track: String, pan: f32 },
    /// A track's parametric EQ (any kind of track), after everything else the track does and
    /// before its fader. Up to 8 bands. `on` switches the whole EQ. `bands` replaces them all.
    /// Or one band: `band` is its number (1-based; one past the last adds a band), with any of
    /// `kind` (low_cut, low_shelf, bell, high_shelf, high_cut, notch), `hz` 20–20000, `db` ±24,
    /// `q` 0.1–20, `band_on`; `remove` takes it out. `clear` removes every band. `gain_db` (±24)
    /// is the level out of the whole EQ.
    SetEq {
        track: String,
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        gain_db: Option<f32>,
        #[serde(default)]
        bands: Option<Vec<aquafire_studio_model::EqBand>>,
        #[serde(default)]
        band: Option<usize>,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        hz: Option<f32>,
        #[serde(default)]
        db: Option<f32>,
        #[serde(default)]
        q: Option<f32>,
        #[serde(default)]
        band_on: Option<bool>,
        #[serde(default)]
        remove: bool,
        #[serde(default)]
        clear: bool,
    },
    /// A track's tape machine (any kind of track): the track printed to analogue tape, before
    /// its EQ. `on` switches it. `drive` 0–1 (how hard the track hits the tape), `saturation`
    /// 0–1, `bias` 0–1 (low is gritty, high is clean), `speed_ips` 7.5, 15 or 30 (slower is
    /// darker and fuller), `warmth` 0–1 (how much top the tape takes away), `wow` and `flutter`
    /// 0–1 (pitch drift and shimmer), `hiss` 0–1 (tape noise: 0 none, 0.5 about −57 dB, 1 about
    /// −36 dB), `mix` 0–1, `level_db` ±12. The level is matched to what
    /// went in, so only `level_db` changes loudness. `reset` puts every knob back first.
    SetTape {
        track: String,
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        drive: Option<f32>,
        #[serde(default)]
        saturation: Option<f32>,
        #[serde(default)]
        bias: Option<f32>,
        #[serde(default)]
        speed_ips: Option<f32>,
        #[serde(default)]
        warmth: Option<f32>,
        #[serde(default)]
        wow: Option<f32>,
        #[serde(default)]
        flutter: Option<f32>,
        #[serde(default)]
        hiss: Option<f32>,
        #[serde(default)]
        mix: Option<f32>,
        #[serde(default)]
        level_db: Option<f32>,
        #[serde(default)]
        reset: bool,
    },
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
    /// Make a section called `name` out of the stretch with no section that holds `at_bar`:
    /// from the section before it (or the song's first sample) to the section after it (or the
    /// song's end). Bar 0 is the lead-in before bar 1.
    AddSection { at_bar: Pos, name: String },
    /// Move the start or end of the named section to `to_bar`, moved to the nearest `snap` line
    /// (default: the nearest beat). A neighbour that shares that border moves with it.
    MoveSectionEdge { name: String, edge: SectionEdge, to_bar: Pos, #[serde(default)] snap: Snap },
    /// Delete the named section; `then` says what happens to its bars.
    DeleteSection { name: String, #[serde(default)] then: SectionGap },
    /// Set the master level in dB (default -6 for headroom; the master has a safety limiter).
    SetMasterGain { db: f32 },
    /// The master's compressor, after the master EQ (`set_eq` with track "master") and before
    /// the master level and the limiter: `on`, `threshold_db` −40–0, `ratio` 1–10, `attack_ms`
    /// 1–100, `release_ms` 50–1000, `makeup_db` 0–12. Only what is given changes.
    /// (The limiter:) `on`, `push_db` 0–18 (turns the mix up into the ceiling: louder), `ceiling_db`
    /// −6–0 (the loudest the output gets), `release_ms` 20–1000. Only what is given changes.
    SetMasterCompressor {
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        threshold_db: Option<f32>,
        #[serde(default)]
        ratio: Option<f32>,
        #[serde(default)]
        attack_ms: Option<f32>,
        #[serde(default)]
        release_ms: Option<f32>,
        #[serde(default)]
        makeup_db: Option<f32>,
    },
    /// The master's limiter, last in the master section: see `SetMasterCompressor` for the order.
    SetMasterLimiter {
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        push_db: Option<f32>,
        #[serde(default)]
        ceiling_db: Option<f32>,
        #[serde(default)]
        release_ms: Option<f32>,
    },
    /// Turn the click on or off.
    SetClick { on: bool },
    SetClickGain { db: f32 },
    /// Loop `start_bar..end_bar` (end exclusive; fractional bars are beats, 16.75 = beat 4 of
    /// bar 16 in 4/4) during playback.
    SetLoop { start_bar: f64, end_bar: f64 },
    /// Loop the named section, or with `to` every section from it through that one (either
    /// order; the loop is the one unbroken run that holds both).
    LoopSection {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    ClearLoop,
    /// Move the playhead. Every position below is a [`Pos`]: a bar or text like "Chorus 1+2s".
    Locate { bar: Pos },
    Play,
    Stop,
    /// Split the track's clip at a position. `track` may be "all".
    SplitClip { track: String, bar: Pos },
    /// Make the song `bars` longer at `at_bar`, on every track: the audio, drum notes, tab,
    /// takes and sections from there on move later. With `copy_from` the new bars are a copy
    /// of what plays from that position (to put back a bar that was cut off, or repeat a
    /// phrase); without it they are empty.
    InsertBars {
        at_bar: Pos,
        bars: f64,
        #[serde(default)]
        copy_from: Option<Pos>,
    },
    /// Remove the audio from `start_bar` to `end_bar`, leaving a gap. `track` may be "all".
    /// Measures which bars are the same music (at most 32 bars from `from_bar`, default the
    /// first 16) on `track`, or on the pitched stems together, and how each track opens the
    /// song. For finding a phrase's length or a bar to stand in for a missing one.
    CompareBars {
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
        #[serde(default)]
        track: Option<String>,
    },
    /// Slips what sounds from `at` on by `ms` (later when positive) on every track; the bar
    /// lines and sections stay (see `Song::slip`).
    SlipAudio { at: Pos, ms: f64 },
    /// Takes a stretch of time out of every track at once (see `Song::remove_time`).
    RemoveTime { from: Pos, to: Pos },
    /// Gives `from`..`to` its own tempo: the click and the ruler follow it there, its first
    /// beat at `from`. Bar numbers, sections and loops stay on the song's grid.
    SetTempoSection { from: Pos, to: Pos, bpm: f64 },
    /// Puts `from`..`to` back on the song's tempo.
    ClearTempoSection { from: Pos, to: Pos },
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
    /// Record: adds an empty track at the right and arms it. `kind` is guitar (default), bass,
    /// vocal or drums (a MIDI track played by a DrumGizmo kit).
    AddTrack { name: String, #[serde(default)] kind: Option<String> },
    /// A copy of a track, placed right after it (in the same group). Whole: everything it has
    /// (its clips and file, its takes, whose files are copied so the two stay independent,
    /// its notes, and every setting). With `settings_only`: an empty track of the same kind
    /// with the same level, pan, tone, tape, EQ and instrument, and nothing recorded. `name`
    /// is the new track's name ("<name> 2" when left out). One undo step.
    DuplicateTrack {
        track: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        settings_only: bool,
    },
    /// Rename a track.
    RenameTrack { track: String, name: String },
    /// Remove a track from the song (its files stay on disk, so undo brings it back).
    DeleteTrack { track: String },
    /// A harmony voice for a sung track, as a new track right after it: the track's audio as
    /// it plays before its stack, sung again `steps` scale steps away in the song's key (2 a
    /// third above, the default; −2 a third below; 4 a fifth above; 7 an octave above), or
    /// always `semitones` away. `key` ("A minor", "F# major") when the one heard from the
    /// song's instruments is wrong. The new track gets a copy of the track's tape, EQ,
    /// compressor, echo and reverb send, 6 dB under it. It is sung as a second singer would:
    /// each held note takes the chord's note (a fourth where the third is not in the chord),
    /// in tune, a moment after the line and in a voice of its own. `parallel`: the line
    /// copied exactly the same distance away instead.
    Harmonize {
        track: String,
        #[serde(default)]
        parallel: bool,
        #[serde(default)]
        steps: Option<i32>,
        #[serde(default)]
        semitones: Option<f32>,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        name: Option<String>,
    },
    /// Pitch correction for a sung track: it plays with each note moved to where the `to`
    /// track (the same part sung in tune, any octave: the vocal stem; it can be muted) has
    /// it, keeping the singer's own vibrato, slides and timing. `amount` 0 to 100, how much
    /// of the way (100 at first). `key` ("A minor"): where `to` sings nothing near, notes go
    /// to the key's nearest note instead of the nearest of the notes `to` sings anywhere;
    /// "" for none. `on`:false turns it off. With only the track:
    /// tunes what plays now again (new takes are tuned as they are recorded).
    Tune {
        track: String,
        #[serde(default)]
        on: Option<bool>,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        amount: Option<f32>,
        #[serde(default)]
        key: Option<String>,
    },
    /// A note of a tuned track put where it is wanted by hand: what is sung from `from` to
    /// `to` plays on `pitch` ("A3", "C#4 +20" for 20 cents above, or a MIDI number), moved
    /// as one so its vibrato and slides stay. Without `pitch` the stretch goes back to what
    /// the tuning decides (no `from` and `to`: every note set by hand does). The notes and
    /// where they start and end: `tune_notes`.
    SetTuneNote {
        track: String,
        #[serde(default)]
        from: Option<Pos>,
        #[serde(default)]
        to: Option<Pos>,
        #[serde(default)]
        pitch: Option<String>,
    },
    /// Lists a tuned track's notes between `from` and `to` (the whole song without): where
    /// each starts and ends, the pitch it was sung on, the pitch it plays on, what the
    /// followed track sings there, and whether it was set by hand. Changes nothing.
    TuneNotes {
        track: String,
        #[serde(default)]
        from: Option<Pos>,
        #[serde(default)]
        to: Option<Pos>,
    },
    /// Changes what a harmony track sings and sings it again from its track as it is now
    /// (so also: after a new take, with nothing else given). `steps`, `semitones`, `key`: the
    /// whole harmony. With `from` and `to`: only that stretch sings `steps`, or nothing with
    /// `silent`. `whole` forgets the stretches first. `voice`: sung as a second singer
    /// (true) or as an exact copy the same distance away (false).
    SetHarmony {
        track: String,
        #[serde(default)]
        voice: Option<bool>,
        #[serde(default)]
        steps: Option<i32>,
        #[serde(default)]
        semitones: Option<f32>,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        from: Option<Pos>,
        #[serde(default)]
        to: Option<Pos>,
        #[serde(default)]
        silent: bool,
        #[serde(default)]
        whole: bool,
    },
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
    /// Move a track to just before another (no `before`: to the end). Groups are left as they
    /// are: a grouped track only changes place inside its group.
    MoveTrack {
        track: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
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
    /// Give a group a stack (guitar tone, tape, EQ, compressor): each of its audio tracks runs
    /// through the group's stack first, then its own. The stack is moved up from `from` (else
    /// the group's first audio track), which keeps none of its own; the other tracks' own
    /// tape, EQ and compressor are removed too unless `keep_own`. Level, pan, volume line and
    /// reverb send stay each track's. `on: false` takes the stack off the group: a track with
    /// nothing of its own gets a copy.
    GroupStack {
        group: String,
        #[serde(default = "yes")]
        on: bool,
        #[serde(default)]
        from: Option<String>,
        #[serde(default)]
        keep_own: bool,
    },
    /// Copy a stack from a track or group to another track or group (by name). The copy is
    /// the target's own from then on. Refused when it would put the same stack on a track
    /// and its group.
    CopyStack { from: String, to: String },
    /// Remove a track's own tape, EQ and compressor (in a group with a stack it then plays
    /// through the group's alone).
    ClearStack { track: String },
    /// Save a track's or group's stack under a name in the album, for any song.
    SaveStack { from: String, name: String },
    /// Put a saved stack on a track or group.
    LoadStack { name: String, to: String },
    /// Delete a saved stack.
    DeleteStack { name: String },
    /// Drums: the kit a drum track plays, by name ("CrocellKit") or drumkit XML path. Kits live
    /// in ~/Music/Aquafire Studio/kits.
    SetKit { track: String, kit: String },
    /// Keys: what a keyboard track plays. `synth` is organ (a tonewheel organ with a rotary
    /// speaker), obxf (an analogue polysynth) or surge (a big hybrid synth); `sound` is one of
    /// that synth's sounds by name (part of a name finds it); `set` moves its controls, by id
    /// ({"upper.drawbar8": 6, "rotary.speed-preset": 2}); `reset` puts every control back to
    /// the sound's own. A new synth or sound drops the controls set before. List sounds and
    /// controls with the keys_sounds and keys_controls commands.
    SetKeys {
        track: String,
        #[serde(default)]
        synth: Option<String>,
        #[serde(default)]
        sound: Option<String>,
        #[serde(default)]
        set: Option<std::collections::BTreeMap<String, f32>>,
        #[serde(default)]
        reset: bool,
    },
    /// Keys: save what a keyboard track plays (its synth, sound and every control moved) as a
    /// keyboard preset called `name`, shared by the album's songs. A name already saved is
    /// overwritten. Surge XT and Odin 2 keep their settings in their own window: not for them.
    SaveKeysPreset { track: String, name: String },
    /// Keys: a saved keyboard preset onto a keyboard track (one undo step).
    OpenKeysPreset { track: String, name: String },
    /// Keys: remove a saved keyboard preset (tracks that play it keep their sound).
    DeleteKeysPreset { name: String },
    /// Drums: save a drum track's kit (with its version) and mix as a kit profile called
    /// `name`, shared by the album's songs. A name already saved is overwritten.
    SaveKitProfile { track: String, name: String },
    /// Drums: a saved kit profile's kit and mix onto a drum track (one undo step).
    OpenKitProfile { track: String, name: String },
    /// Drums: give a saved kit profile a new name (drum tracks in this song that use it follow).
    RenameKitProfile { from: String, to: String },
    /// Drums: one drum's level and EQ on a drum track, in dB (0 = as the kit's mix has it,
    /// −24…+24). `part` is kick, snare, toms, cymbals, overheads or room; give only what changes.
    /// Drums: the reverb on a drum track's kit (fed mostly by the snare and toms): kind room,
    /// plate, hall, chamber or gated (picking one also sets its usual decay and pre-delay unless
    /// given), amount 0 off … 1, decay in seconds (gated: the gate's time), pre-delay in ms,
    /// tone 0 dark … 1 bright. Give only what changes.
    SetDrumReverb {
        track: String,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        amount: Option<f32>,
        #[serde(default)]
        decay_s: Option<f32>,
        #[serde(default)]
        predelay_ms: Option<f32>,
        #[serde(default)]
        tone: Option<f32>,
    },
    /// Drums: how one drum's hits are shaped on a drum track. `part` as for `set_drum_mix`.
    /// attack and sustain in dB (−12…+12: the front of each hit, and the ring after it), a
    /// narrow ring band (ring_hz 60…12000, ring_db −24…+12) to cut a ring or bring out a tone,
    /// and send in dB (how much more or less of it goes to the reverb). `squeeze` is a compressor
    /// on the drum, 0 off … 1 hard. Give only what changes.
    SetDrumShape {
        track: String,
        part: String,
        #[serde(default)]
        attack: Option<f32>,
        #[serde(default)]
        sustain: Option<f32>,
        #[serde(default)]
        ring_hz: Option<f32>,
        #[serde(default)]
        ring_db: Option<f32>,
        #[serde(default)]
        send: Option<f32>,
        /// A gate on the drum's mics, 0 off … 1 shut tight between its hits.
        #[serde(default)]
        gate: Option<f32>,
        /// A compressor on the drum, 0 off … 1 hard.
        #[serde(default)]
        squeeze: Option<f32>,
    },
    /// Drums: one of the kit's microphones, by its channel name ("SnareTop", "OHLeft"…): level
    /// in dB on top of the kit's own balance (−60…+12), mute, solo, and flip (its polarity).
    SetKitMic {
        track: String,
        mic: String,
        #[serde(default)]
        level: Option<f32>,
        #[serde(default)]
        mute: Option<bool>,
        #[serde(default)]
        solo: Option<bool>,
        #[serde(default)]
        flip: Option<bool>,
        /// −1 left … +1 right; anything outside that puts it back at the kit's own place.
        #[serde(default)]
        pan: Option<f32>,
        /// The microphone it sounds like ("sm57", "md421", "u47fet"…); "kit" for the kit's own.
        #[serde(default)]
        model: Option<String>,
        /// How far it stands from its drum: −1 as near as it goes … 0 the kit's own … +1 as
        /// far (an overhead's height). The room mics stand where `set_kit_bus` `room_m` says.
        #[serde(default)]
        distance: Option<f32>,
        /// Where on the drum it points: −1 the middle of the head … 0 the kit's own … +1 the edge.
        #[serde(default)]
        position: Option<f32>,
    },
    /// Drums: the whole kit after the mics are mixed: drive (saturation, dB on top of the
    /// kit's own, −12 clean … +6), smash (the parallel compression under the kit, −24…+12 dB),
    /// room_m (how far back the room mics are, 0…12 m) and width (the overheads, 0 mono … 1).
    SetKitBus {
        track: String,
        #[serde(default)]
        drive: Option<f32>,
        #[serde(default)]
        smash: Option<f32>,
        #[serde(default)]
        room_m: Option<f32>,
        #[serde(default)]
        width: Option<f32>,
        /// The room around the room mics: "own" (the kit's), "small", "medium" or "large".
        #[serde(default)]
        room_size: Option<String>,
    },
    /// Drums: puts a drum track's kit mix back as the kit has it: one drum's level, EQ and
    /// shape with `part`, one change with `change` (a key of the state's kit changes, as for
    /// `compare_kit`), or everything (drums, mics, bus; the reverb stays) with neither.
    ResetKitMix {
        track: String,
        #[serde(default)]
        part: Option<String>,
        #[serde(default)]
        change: Option<String>,
    },
    SetDrumMix {
        track: String,
        part: String,
        #[serde(default)]
        level: Option<f32>,
        #[serde(default)]
        low: Option<f32>,
        #[serde(default)]
        mid: Option<f32>,
        #[serde(default)]
        high: Option<f32>,
    },
    /// Drums: reads a MIDI file's notes onto a drum track, on the song's beat grid (the file's
    /// beats become the song's beats from `at_bar`, default 1, whatever tempo the file has).
    /// `replace` clears the notes in that span first (default true).
    ImportMidi {
        track: String,
        path: String,
        #[serde(default)]
        at_bar: Option<f64>,
        #[serde(default)]
        replace: Option<bool>,
    },
    /// Drums: listens to a drum recording (an audio track, `from`) and writes what it hears onto
    /// a drum track as notes: kick, snare and floor tom timed as they were played, hats, ride
    /// and crashes on the sixteenths. `ride`: the bars where the cymbal is the ride, as
    /// [first, last] pairs (left out: decided from how the cymbals ring; [] for hats
    /// throughout). `humanize` (default true) lets the cymbals follow the kick and snare's
    /// timing and gives flat velocities a played shape; `even` (default true) takes the slow
    /// drift out of each drum's level. `from_bar`..`to_bar` redoes only those bars. The notes
    /// in that span are replaced.
    TranscribeDrums {
        from: String,
        track: String,
        #[serde(default)]
        ride: Option<Vec<(i64, i64)>>,
        #[serde(default)]
        humanize: Option<bool>,
        #[serde(default)]
        even: Option<bool>,
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
    },
    /// Drums: a drum track's notes in bars `from_bar`..`to_bar` (at most 32 bars) as text, one
    /// row per kind of drum and one column per sixteenth. With `recording` (an audio track),
    /// what is heard in that recording is shown under each bar, to compare.
    DrumChart {
        track: String,
        from_bar: f64,
        #[serde(default)]
        to_bar: Option<f64>,
        #[serde(default)]
        recording: Option<String>,
    },
    /// Drums: measures a drum track's kit, as it sounds through its mix now, against a drum
    /// recording of the same part (an audio track): each drum's level, shape, spectrum and
    /// place on clean hits, and the whole kit's loudness, peaks, density, spectrum and width.
    /// Bars `from_bar`..`to_bar` only, if given. Changes nothing.
    MatchKit {
        track: String,
        recording: String,
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
    },
    /// Measures an audio track, as it sounds through its tuning, tape, EQ, compressor and
    /// de-esser now (no echo, reverb, fader or pan), against a recording of the same part
    /// (another audio track as it is on disk: a sung take against the vocal stem it
    /// replaces): level, how even, peaks, "s" sounds, noise floor and tone in 16 bands,
    /// and the same for the track untouched. Bars `from_bar`..`to_bar` only, if given.
    /// Changes nothing.
    MatchSound {
        track: String,
        recording: String,
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
    },
    /// Drums: removes a drum track's notes in bars `from_bar`..`to_bar` (all of them if neither
    /// is given).
    ClearNotes {
        track: String,
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
    },
    /// Tab: writes a guitar track's tablature (key, tuning, chords, fretted notes per part).
    /// Only what is given changes. With `from_bar`/`to_bar`, the chords and the notes of the
    /// parts given are replaced in those bars only, so a tab can be written a section at a
    /// time; without them the chords and the parts given replace what was there.
    SetTab {
        track: String,
        #[serde(default)]
        key: Option<String>,
        /// Open strings, lowest first, as note names ("E2").
        #[serde(default)]
        tuning: Option<Vec<String>>,
        #[serde(default)]
        capo: Option<u8>,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default)]
        chords: Option<Vec<aquafire_studio_model::TabChord>>,
        #[serde(default)]
        parts: Option<Vec<aquafire_studio_model::TabPart>>,
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
    },
    /// Tab: removes a track's tablature.
    ClearTab {
        track: String,
    },
    /// Drums: edits a drum track's written notes in one undo step: every hit in `remove` goes,
    /// then every hit in `add` is written. A hit is named by its bar position (1-based, with
    /// fractions: 17.25 is beat 2 of bar 17 in 4/4) and its drum (General MIDI key: 36 kick,
    /// 38 snare, 42 closed hat, 46 open hat, 49 crash, 51 ride…). Moving a hit is removing it
    /// and adding it elsewhere. `stroke` joins the commands of one drag into one undo step.
    EditNotes {
        track: String,
        #[serde(default)]
        remove: Vec<NoteAt>,
        #[serde(default)]
        add: Vec<NoteIn>,
        #[serde(default)]
        stroke: Option<u32>,
    },
    /// Quantize: the notes of a drum or keyboard track moved onto the grid for real (unlike
    /// `Straighten`, which keeps them sounding where they were). `grid` 1/4, 1/8, 1/16
    /// (default), 1/32, 1/8T, 1/16T; `strength` 0–1 (default 1: all the way); `lengths`: held
    /// notes also get a whole number of steps; no bars: the whole track.
    Quantize {
        track: String,
        #[serde(default)]
        grid: Option<String>,
        #[serde(default)]
        strength: Option<f32>,
        #[serde(default)]
        lengths: Option<bool>,
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
    },
    /// How long keys are held, in beats, for the notes named (a keyboard track).
    SetNoteLength {
        track: String,
        notes: Vec<NoteAt>,
        beats: f64,
    },
    /// Drums: how hard hits are played. `vel` sets it (1–127); `by` adds to it.
    SetVelocity {
        track: String,
        notes: Vec<NoteAt>,
        #[serde(default)]
        vel: Option<u8>,
        #[serde(default)]
        by: Option<i32>,
    },
    /// Drums: moves the notes in bars `from_bar`..`to_bar` (all if neither is given) onto the
    /// grid and keeps what was left over as each note's nudge, so nothing sounds different.
    /// `grid`: "auto" (default: sixteenths, or a thirty-second or triplet where a note is
    /// closer to one), "1/8", "1/16", "1/32".
    Straighten {
        track: String,
        #[serde(default)]
        grid: Option<String>,
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
    },
    /// Drums: removes the nudges of the notes in bars `from_bar`..`to_bar` (all if neither is
    /// given), so they sit exactly where they are written.
    ClearNudges {
        track: String,
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
    },
    /// Drums: how the written notes are played. `preset`: machine (exactly as written), tight,
    /// live, laid_back, shuffle. Or set parts of it: `amount` 0–1 (how much of the whole feel),
    /// `swing` 0–1 on `swing_on` "eighth" or "sixteenth", `wander_ms` (the kit drifting around
    /// the beat), `loose_ms` (each hit's scatter), `dynamics` 0–1, and how far each drum sits
    /// behind (+) or ahead of (−) the beat: `kick_ms`, `snare_ms`, `hats_ms`, `toms_ms`,
    /// `cymbals_ms`. `seed` picks another take of the same feel. The notes are not changed.
    SetFeel {
        track: String,
        #[serde(default)]
        preset: Option<String>,
        #[serde(default)]
        amount: Option<f32>,
        #[serde(default)]
        swing: Option<f32>,
        #[serde(default)]
        swing_on: Option<aquafire_studio_model::SwingOn>,
        #[serde(default)]
        wander_ms: Option<f32>,
        #[serde(default)]
        loose_ms: Option<f32>,
        #[serde(default)]
        dynamics: Option<f32>,
        #[serde(default)]
        kick_ms: Option<f32>,
        #[serde(default)]
        snare_ms: Option<f32>,
        #[serde(default)]
        hats_ms: Option<f32>,
        #[serde(default)]
        toms_ms: Option<f32>,
        #[serde(default)]
        cymbals_ms: Option<f32>,
        #[serde(default)]
        seed: Option<u32>,
    },
    /// Drums: saves the notes written in `bars` bars from `from_bar` as a pattern for the whole
    /// album (replacing one of the same name).
    SavePattern { track: String, name: String, from_bar: f64, bars: u32 },
    /// Drums: writes a saved pattern onto a drum track from `at_bar`, `times` over (default
    /// 1). `replace` (default true) clears the notes it covers first.
    StampPattern {
        track: String,
        name: String,
        at_bar: f64,
        #[serde(default)]
        times: Option<u32>,
        #[serde(default)]
        replace: Option<bool>,
    },
    /// Drums: deletes a saved pattern.
    DeletePattern { name: String },
    /// Drums: saves a drum track's written notes (no nudges, no feel) as a MIDI file. A
    /// relative `path` is inside the song folder.
    ExportMidi {
        track: String,
        path: String,
        #[serde(default)]
        from_bar: Option<f64>,
        #[serde(default)]
        to_bar: Option<f64>,
    },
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
    /// Producer: links a recorded track to the stem it replaces (`to`, a track with audio of
    /// its own), the reference its takes are graded against. null unlinks it.
    SetReference {
        track: String,
        #[serde(default)]
        to: Option<String>,
    },
    /// Producer: grades the takes of a recorded track (or one, by its number) against its
    /// reference and keeps the grades on the track: a score out of 100, timing (where the
    /// take sits against the reference, half bar by half bar; a guitar's clean signal is
    /// timed where it was kept), for an instrument how alike the notes are (differences are
    /// marked as possible slips, never scored: the part may be the player's own reading),
    /// for a voice the sung pitch in cents; marks at the bars to listen to again, and the
    /// best take of each recording run. A track with no reference linked uses the only stem
    /// of its kind. Grades are not undone; grading again replaces them.
    GradeTrack {
        track: String,
        #[serde(default)]
        take: Option<u32>,
    },
    /// Producer: dismisses the critiques at `bar` on a graded track as not faults (all of
    /// them there, or one `kind`: early, late, uneven, missed, notes, sharp, flat, pitch),
    /// with the `reason`. Nothing of that sort is held against any take of the track over
    /// that stretch from then on, and the scores are measured again without it. `restore`
    /// counts them again.
    DismissMark {
        track: String,
        bar: f64,
        #[serde(default)]
        kind: Option<String>,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        restore: bool,
    },
    /// Practice: bars of click (0–4) before playback starts; `each_pass` also counts in before
    /// every pass of the loop. Practice settings apply only in Practice mode and are not undone.
    SetCountIn { bars: u32, #[serde(default)] each_pass: Option<bool> },
    /// Beats of click between the passes of a loop (0–16, 0 = none), so there is a moment to
    /// get ready before it comes round again. Practice and Record.
    SetLoopGap { beats: f64 },
    /// Practice: the track being learnt or replaced ("none" for no part).
    SetPracticePart { track: String },
    /// Practice: the part's level while practising, in dB (-60 or lower is silent; 0 is as mixed).
    SetPartLevel { db: f32 },
    /// Practice: playback speed in percent (50–100); the pitch stays.
    SetSpeed { percent: f64 },
    /// Practice A/B: `on` plays the part at its mix level to compare; `off` dims it again.
    ComparePart { on: bool },
    /// Kit A/B: `on` plays every drum track's kit untouched (none of the Kit view's levels, EQ,
    /// shapes, mic models, room, drive or reverb), `off` plays your kit sound again. With
    /// `without` only that one change is taken out while it is on ("mic:SnareTop", "part:Kick",
    /// "room", "overheads", "bus", "reverb": the keys of the state's kit changes), to hear what
    /// it does. Not saved.
    /// With `before` it is the mix as it was when Focus started (or at the last `kit_mark`).
    CompareKit {
        on: bool,
        #[serde(default)]
        without: Option<String>,
        #[serde(default)]
        before: bool,
    },
    /// Kit view's Focus: with the song stopped, one drum loops alone on the same hits every
    /// time, so a change to its mics can be heard and compared. Name a `part` ("Kick", "Snare",
    /// "Toms", "Cymbals", "Overheads", "Room") or a `mic` (its part is taken); `track` is the
    /// drum track (the first one when left out). `solo` plays only that part's mics. Starting
    /// it keeps the mix as it is now as "before". `on: false` (or Play) ends it. Not saved.
    KitFocus {
        #[serde(default)]
        track: Option<String>,
        #[serde(default)]
        part: Option<String>,
        #[serde(default)]
        mic: Option<String>,
        #[serde(default = "yes")]
        on: bool,
        #[serde(default)]
        solo: Option<bool>,
    },
    /// Focus: what the loop plays: `to` "before", "now" or "difference" (only what the change
    /// adds or takes away); `match` plays now as loud as before, so louder is not mistaken
    /// for better.
    KitListen {
        #[serde(default)]
        to: Option<String>,
        #[serde(default, rename = "match")]
        matched: Option<bool>,
    },
    /// Focus: the mix as it is now becomes "before".
    KitMark,
    /// Drums: a whole-kit setup onto a drum track: mics, where they stand, the room and the
    /// balance in one step ("tight_dry", "modern_metal", "big_room", "garage", "three_mics").
    /// The kit's reverb stays.
    KitSetup { track: String, setup: String },
    /// Tone: change one setting of the current guitar tone. `path` names it: `input_db`,
    /// `output_db`, `gate.on|threshold_db|hold_ms|release_ms`, `compressor.on|threshold_db|ratio|attack_ms|release_ms|level_db|blend`,
    /// `boost.on|level_db|tight_hz|mid_db`, `phaser.on|rate_hz|depth|feedback|mix`,
    /// `pedal.on|input_db|output_db|level`, `amp.on|input_db|output_db|level` (level is
    /// `raw`, `normalized` or `calibrated`), `eq.on`, `eq.N` (band N of the chain's parametric EQ: an object of `kind`, `hz`, `db`, `q`,
    /// `on`, or "remove"; one past the last adds a band), `eq.N.hz|db|q|kind|on`, `eq.bands`, and the
    /// amp knobs `eq.low_cut_hz|bass_db|mid_db|mid_hz|treble_db|high_cut_hz` (the first band of their kind),
    /// `cab.on|blend` (0 = IR A, 1 = IR B), `spread.on|width|time_ms|drift|tone_hz` (the analog
    /// spreader: width 0..1, time 5..40 ms, drift 0..1), `delay.on|beats|feedback|mix|high_cut_hz` (beats:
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
    /// Tone: whose tone the guitar plays through and tone changes go to. A track made in
    /// Aquafire Studio keeps its own tone: from the first change made while it is the one, the
    /// settings are saved on the track and no other track or saved tone changes. null goes
    /// back to the shared tone. Picking or arming such a track in the app does this.
    TrackTone { track: Option<String> },
    /// Tone: drops a track's own tone, so it plays the shared one again, or its group's when
    /// the group's stack has a tone.
    ClearTrackTone { track: String },
    /// Which interface input a track made here records from, as it is: 1, 2, … for a
    /// microphone or a line, with no guitar tone on it. null (or 0) is the guitar input,
    /// played through the tone. Arming the track makes that input the one heard and metered.
    SetTrackInput { track: String, input: Option<u8> },
    /// Tone: gives a track under a group stack with a tone its own copy of that tone, so its
    /// amp, spread, echo, reverb and the rest are set for it alone. The group's tape, EQ and
    /// compressor still run after it. `clear_track_tone` takes it back to the group's tone.
    OwnTone { track: String },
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

fn yes() -> bool {
    true
}

/// What tuning heard in one source of a tuned track (its own file or a take) and decided.
struct TuneLine {
    /// Where the source's start sits in the song.
    at_s: f64,
    /// The pitch sung and the pitch the followed track sings, per pitch frame (Hz, 0: none).
    f0: Vec<f32>,
    guide: Vec<f32>,
    /// How far each frame is moved, before any note set by hand.
    auto: Vec<f32>,
    report: an::harmony::Tuned,
}

impl TuneLine {
    /// How far each frame is moved with `notes` set by hand.
    fn ratios(&self, notes: &[aquafire_studio_model::harmony::TuneNote]) -> Vec<f32> {
        let mut ratios = self.auto.clone();
        let frame = |t: f64| ((t - self.at_s) / an::harmony::HOP_S).round().max(0.0) as usize;
        let pins: Vec<(usize, usize, f32)> = notes.iter().map(|n| (frame(n.from_s), frame(n.to_s), n.pitch)).filter(|(a, b, _)| b > a).collect();
        an::harmony::pin_notes(&self.f0, &mut ratios, &pins);
        ratios
    }
}

/// A tuned track's pitch for the pitch editor ([`Engine::tune_view`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TuneView {
    pub lines: Vec<TuneViewLine>,
    pub notes: Vec<TuneViewNote>,
}

/// One stretch a clip plays: MIDI pitch every 10 ms from `from_s` (NaN: nothing sung).
#[derive(Debug, Clone, PartialEq)]
pub struct TuneViewLine {
    pub from_s: f64,
    pub sung: Vec<f32>,
    pub plays: Vec<f32>,
    /// The followed track, in the octave of the singing.
    pub guide: Vec<f32>,
}

/// A sung note: where it is in the song, the pitch it was sung on and plays on, and what
/// the followed track sings under it (in the singing's octave).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TuneViewNote {
    pub from_s: f64,
    pub to_s: f64,
    pub sung: f32,
    pub plays: f32,
    pub guide: Option<f32>,
    pub by_hand: bool,
}

impl Command {
    /// Transport and loop commands are not song edits: no undo entry.
    fn is_edit(&self) -> bool {
        !matches!(self, Command::Locate { .. } | Command::Play | Command::Stop | Command::Arm { .. } | Command::Record | Command::ListenTake { .. } | Command::SetLoop { .. } | Command::LoopSection { .. } | Command::ClearLoop | Command::OpenSong { .. } | Command::NextSong | Command::PreviousSong | Command::NewAlbum { .. } | Command::RenameAlbum { .. } | Command::DeleteAlbum { .. } | Command::MoveSong { .. } | Command::ComparePart { .. } | Command::CompareKit { .. } | Command::KitFocus { .. } | Command::KitListen { .. } | Command::KitMark | Command::Bounce { .. } | Command::DrumChart { .. } | Command::CompareBars { .. } | Command::MatchKit { .. } | Command::TuneNotes { .. }) && !self.is_setting() && !self.is_tone()
    }
    /// Guitar tone and rig commands: they need no song and are saved to the tone, not undone.
    pub fn is_tone(&self) -> bool {
        matches!(self, Command::SetTone { .. } | Command::LoadCapture { .. } | Command::LoadCab { .. } | Command::OpenTone { .. } | Command::NewTone { .. } | Command::RenameTone { .. } | Command::SetMonitor { .. } | Command::SetInterfaceLevel { .. })
    }
    /// Practice settings: saved with the song but not undo steps.
    fn is_setting(&self) -> bool {
        matches!(self, Command::SetCountIn { .. } | Command::SetLoopGap { .. } | Command::SetPracticePart { .. } | Command::SetPartLevel { .. } | Command::SetSpeed { .. } | Command::TrackTone { .. } | Command::ClearTrackTone { .. } | Command::OwnTone { .. } | Command::GradeTrack { .. } | Command::DismissMark { .. })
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
    /// Saved kit profiles (when the song has a drum track).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kit_profiles: Vec<String>,
}

/// Practice settings as the assistant sees them.
#[derive(Debug, Clone, Serialize)]
pub struct PracticeSummary {
    /// Whether Practice mode is showing (the settings only apply then).
    pub active: bool,
    pub count_in_bars: u32,
    pub count_in_each_pass: bool,
    pub loop_gap_beats: f64,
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

/// What is still loading (see [`Engine::loading`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize)]
pub struct Loading {
    /// Drum kits of tracks with notes still loading their samples; Play waits for them.
    pub kits: usize,
    /// A drum part being rendered ahead, 0–1 (the live kit plays it meanwhile).
    pub rendering: Option<f32>,
    /// Play was pressed while a kit loaded: it starts by itself once they are in.
    pub play_waiting: bool,
}

pub struct Engine {
    album_dir: PathBuf,
    song_dir: Option<PathBuf>,
    song: Option<Arc<Song>>,
    audio: HashMap<u32, Arc<Audio>>,
    history: Vec<Change>,
    /// The last level change (track name, when, history length after it): a fader drag sends
    /// many, and those close together on one track become one undo step.
    last_gain: Option<(String, std::time::Instant, usize)>,
    /// Observations for the "Aquafire Studio noticed" card.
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
    /// Pitch-corrected copies of what tuned tracks play: by track, take (none: the track's
    /// file) and a key of the settings and audio they were made from.
    tuned: HashMap<(u32, Option<u32>, u64), Arc<Audio>>,
    /// What the tuning heard and decided for each of those, before any note set by hand:
    /// kept so moving a note does not listen to the whole take again.
    tune_lines: HashMap<(u32, Option<u32>, u64), Arc<TuneLine>>,
    /// The track Record records onto.
    armed: Option<u32>,
    /// The track picked in the app: a MIDI keyboard plays it when it is a MIDI track.
    picked: Option<u32>,
    /// The track whose tone is in use ([`Command::TrackTone`]).
    tone_track: Option<u32>,
    /// Takes played through their track's tone ([`reamp`]).
    reamp: reamp::Reamp,
    /// Tracks' audio through their EQ.
    eq: std::sync::Mutex<eq::EqCache>,
    /// The master's filters, limiter and meter as they run during playback.
    master_run: Arc<std::sync::Mutex<master::Chain>>,
    recorder: Option<record::Recorder>,
    rec: Option<Recording>,
    /// Record mode is showing: the count-in applies there too.
    record_mode: bool,
    audition: Option<Audition>,
    /// MIDI tracks' live instruments, by track id.
    players: HashMap<u32, Arc<instrument::Player>>,
    /// Tracks' own tone chains for playing their takes while the tone changes (see [`live`]).
    live_tones: HashMap<u32, live::ToneLive>,
    /// Drum parts' raw mics mixed live while the kit mix changes.
    live_drums: HashMap<u32, Arc<live::LiveDrums>>,
    /// Tracks whose stack the audio thread runs while it is being changed, by track id.
    live_strips: HashMap<u32, strip::StripLive>,
    /// Play was asked for while a drum kit was still loading: it starts once they are in.
    play_waiting: bool,
    /// Kit A/B ([`Command::CompareKit`]): the kits play untouched, live.
    kit_untouched: bool,
    /// One change taken out of the kits while it is held ([`Command::CompareKit`] `without`):
    /// its key, and each drum track's mix without it.
    kit_without: Option<(String, Vec<(u32, aquafire_studio_model::KitMix)>)>,
    /// MIDI tracks' parts rendered ahead, by track id (see [`instrument::Frozen`]).
    frozen: HashMap<u32, instrument::Frozen>,
    frozen_done: (std::sync::mpsc::Sender<instrument::Rendered>, std::sync::mpsc::Receiver<instrument::Rendered>),
    /// When a drum's level or EQ last changed: the part renders ahead again once the knob has
    /// rested a moment (the live kit plays the change at once).
    drum_mix_at: Option<std::time::Instant>,
    /// Each drum track's focus clip (its kit's raw mics for the focus phrases), by track id,
    /// with the kit it was made from.
    focus_clips: HashMap<u32, (PathBuf, focus::Slot)>,
    focus_made: (std::sync::mpsc::Sender<focus::Made>, std::sync::mpsc::Receiver<focus::Made>),
    /// Kit view's Focus, while it is on.
    focus: Option<Focus>,
    /// Each drum track's mix as it was when Focus started or at the last Mark: "before".
    kit_before: HashMap<u32, aquafire_studio_model::KitMix>,
    kit_measured: (std::sync::mpsc::Sender<focus::Analysis>, std::sync::mpsc::Receiver<focus::Analysis>),
    kit_measuring: bool,
    /// What is waiting to be measured (its key and since when), and what was measured last.
    kit_measure: Option<(u64, std::time::Instant)>,
    kit_measured_key: u64,
    /// The measured drum track and each of its mics' share of its drum's sound, dB.
    kit_shares: Option<(u32, [f32; aquafire_studio_model::KIT_MICS])>,
    kit_report: Option<focus::Report>,
    /// Notes played on the keyboard (song frame, key, velocity) while recording a MIDI track.
    midi_in: Option<rtrb::Consumer<(u64, u8, u8)>>,
    /// The notes of the MIDI recording in progress, filed into the track when it ends.
    midi_take: Vec<Note>,
}

/// Kit view's Focus: a drum's phrase looping through the mix before and the mix now.
struct Focus {
    track: u32,
    part: usize,
    mic: Option<usize>,
    solo: bool,
    listen: focus::Listen,
    matched: bool,
    /// Now's gain to be as loud as before, from the last measurement.
    match_gain: f32,
    /// Only its own mics: how far they are raised to be heard, from the last measurement.
    lift: f32,
    play: Arc<focus::Play>,
}

/// Focus as the screen and the assistant see it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KitFocus {
    pub track: String,
    pub part: String,
    pub mic: Option<String>,
    pub solo: bool,
    /// "before", "now" or "difference".
    pub listen: focus::Listen,
    #[serde(rename = "match")]
    pub matched: bool,
    /// How far through its phrase the loop is, 0–1.
    pub progress: f32,
    /// With only its own mics: how many dB they are raised by so they can be heard.
    pub raised_db: f32,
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

/// Who a stack belongs to: a track or a group (by id).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Owner {
    Track(u32),
    Group(u32),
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
            tuned: HashMap::new(),
            tune_lines: HashMap::new(),
            armed: None,
            picked: None,
            tone_track: None,
            reamp: reamp::Reamp::new(),
            eq: Default::default(),
            master_run: Default::default(),
            recorder: None,
            rec: None,
            record_mode: false,
            audition: None,
            players: HashMap::new(),
            live_tones: HashMap::new(),
            live_drums: HashMap::new(),
            live_strips: HashMap::new(),
            play_waiting: false,
            kit_untouched: false,
            kit_without: None,
            frozen: HashMap::new(),
            frozen_done: std::sync::mpsc::channel(),
            drum_mix_at: None,
            focus_clips: HashMap::new(),
            focus_made: std::sync::mpsc::channel(),
            focus: None,
            kit_before: HashMap::new(),
            kit_measured: std::sync::mpsc::channel(),
            kit_measuring: false,
            kit_measure: None,
            kit_measured_key: 0,
            kit_shares: None,
            kit_report: None,
            midi_in: None,
            midi_take: Vec::new(),
        }
    }

    /// Files the notes of a MIDI recording into its track (one undo step).
    fn file_midi_take(&mut self, track: u32) -> String {
        let mut notes = std::mem::take(&mut self.midi_take);
        let name = self.track_name(track);
        if notes.is_empty() {
            return format!("{name}: nothing played");
        }
        notes.sort_by(|a, b| a.t_s.total_cmp(&b.t_s));
        let (a, b) = (notes[0].t_s, notes[notes.len() - 1].t_s);
        let n = notes.len();
        let label = format!("{name}: {n} notes recorded (bars {}–{})", self.bar_of(a), self.bar_of(b));
        let before = self.song.clone();
        let r = self.edit(|song| {
            let m = song.track_mut(track).and_then(|t| t.midi.as_mut()).ok_or(Error::NoTrack(track.to_string()))?;
            m.notes.extend(notes);
            m.notes.sort_by(|x, y| x.t_s.total_cmp(&y.t_s));
            Ok(())
        });
        match (r, before) {
            (Ok(()), Some(before)) => match self.commit(Who::You, &label, before) {
                Ok(()) => label,
                Err(e) => format!("Recording: {e}"),
            },
            (Err(e), _) => format!("Recording: {e}"),
            _ => label,
        }
    }

    /// The audio thread's side of MIDI recording: it pushes (song frame, key, velocity) for
    /// each note played while recording.
    /// The notes played so far in the take being recorded on a MIDI track (a key still held
    /// has no length yet); empty when not recording.
    pub fn recording_notes(&self) -> &[Note] {
        if self.rec.is_some() { &self.midi_take } else { &[] }
    }

    pub fn midi_capture(&mut self) -> rtrb::Producer<(u64, u8, u8)> {
        let (tx, rx) = rtrb::RingBuffer::new(4096);
        self.midi_in = Some(rx);
        tx
    }

    /// A MIDI track's live instrument (loading, ready or failed).
    pub fn player(&self, track: u32) -> Option<&Arc<instrument::Player>> {
        self.players.get(&track)
    }

    /// Plays a drum (a pad on the screen) on a MIDI track now.
    pub fn hit(&self, track: u32, key: u8, vel: u8) {
        if let Some(p) = self.players.get(&track) {
            p.hit(key, vel);
        }
    }

    /// The kit a drum track plays.
    pub fn kit_of(&self, track: u32) -> Option<aquafire_studio_plugins::Kit> {
        let t = self.song.as_ref()?.track(track)?;
        let kit = t.midi.as_ref()?.instrument.kit()?;
        let folder = kit.parent()?;
        aquafire_studio_plugins::kit::kits_in(folder).into_iter().find(|k| &k.file == kit)
    }

    /// The drum track called `track`, by id.
    fn drum_track(&self, track: &str) -> Result<u32, Error> {
        let s = self.song.as_ref().ok_or(Error::NoSong)?;
        let id = Self::find_track(s, track)?;
        if !s.track(id).is_some_and(|t| t.is_drums()) {
            return Err(Error::Invalid(format!("{} is not a drum track", self.track_name(id))));
        }
        Ok(id)
    }

    /// The drum or keyboard track called `track`, by id: one whose part is notes.
    fn note_track(&self, track: &str) -> Result<u32, Error> {
        let s = self.song.as_ref().ok_or(Error::NoSong)?;
        let id = Self::find_track(s, track)?;
        if !s.track(id).is_some_and(|t| t.is_midi()) {
            return Err(Error::Invalid(format!("{} is not a drum or keyboard track", self.track_name(id))));
        }
        Ok(id)
    }

    /// The keyboard track called `track`, by id.
    fn keys_track(&self, track: &str) -> Result<u32, Error> {
        let s = self.song.as_ref().ok_or(Error::NoSong)?;
        let id = Self::find_track(s, track)?;
        if !s.track(id).is_some_and(|t| t.is_keys()) {
            return Err(Error::Invalid(format!("{} is not a keyboard track (add one with add_track kind keys)", self.track_name(id))));
        }
        Ok(id)
    }

    /// The sound a new keyboard track starts on: the synth's first.
    fn first_sound(k: aquafire_studio_model::KeysSynth) -> String {
        aquafire_studio_plugins::keys::sounds(k).first().map(|s| s.id.clone()).unwrap_or_default()
    }

    /// The mic channels of the kit a drum track plays, in order.
    fn kit_mics(&self, id: u32) -> Vec<String> {
        let file = self.song.as_ref().and_then(|s| s.track(id)).and_then(|t| t.midi.as_ref()).and_then(|m| m.instrument.kit().cloned());
        file.and_then(|f| aquafire_studio_plugins::find_kits(&aquafire_studio_plugins::kits_dir()).into_iter().find(|k| k.file == f)).map(|k| k.channels.into_iter().take(aquafire_studio_model::KIT_MICS).collect()).unwrap_or_default()
    }

    /// Finds a kit by name or path ("CrocellKit", "crocell", a drumkit XML file); with no name,
    /// the preferred installed kit (CrocellKit when it is there).
    pub fn find_kit(name: Option<&str>) -> Result<aquafire_studio_plugins::Kit, Error> {
        let dir = aquafire_studio_plugins::kits_dir();
        if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
            let p = PathBuf::from(n);
            if p.is_file() {
                return aquafire_studio_plugins::kit::kits_in(p.parent().unwrap_or(&dir)).into_iter().find(|k| k.file == p).ok_or_else(|| Error::Invalid(format!("{n} is not a DrumGizmo kit with a MIDI map")));
            }
            let kits = aquafire_studio_plugins::find_kits(&dir);
            let l = n.to_lowercase();
            let folder = |k: &aquafire_studio_plugins::Kit| k.file.parent().and_then(|p| p.file_name()).map(|f| f.to_string_lossy().to_lowercase()).unwrap_or_default();
            return kits
                .iter()
                .find(|k| k.name.to_lowercase() == l || folder(k) == l)
                .or_else(|| kits.iter().find(|k| k.name.to_lowercase().contains(&l) || folder(k).contains(&l)))
                .cloned()
                .ok_or_else(|| Error::Invalid(format!("no kit called {n} in {} (kits: {})", dir.display(), kits.iter().map(|k| k.name.as_str()).collect::<Vec<_>>().join(", "))));
        }
        let kits = aquafire_studio_plugins::find_kits(&dir);
        kits.iter()
            .find(|k| k.file.to_string_lossy().to_lowercase().contains("crocellkit_default"))
            .or(kits.iter().find(|k| k.file.to_string_lossy().to_lowercase().contains("crocell")))
            .or(kits.iter().find(|k| k.midimap.is_some()))
            .cloned()
            .ok_or_else(|| Error::Invalid(format!("no DrumGizmo kits yet: unzip one into {}", dir.display())))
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
    /// The track whose tone is in use, and whether it has settings of its own yet.
    pub fn tone_track(&self) -> Option<(u32, bool)> {
        let id = self.tone_track?;
        let s = self.song.as_ref()?;
        Some((id, s.tone_of(s.track(id)?).is_some()))
    }

    /// Makes `id`'s tone the one in use (`None`: the shared tone).
    fn follow_tone(&mut self, id: Option<u32>) {
        if id == self.tone_track {
            return;
        }
        self.tone_track = id;
        let own = id.and_then(|id| {
            let s = self.song.as_ref()?;
            s.tone_of(s.track(id)?).cloned()
        });
        match (id, own) {
            (Some(_), Some(tone)) => self.tone.adopt(tone, true),
            // No settings of its own yet: the shared tone, until something is changed.
            (Some(_), None) => {
                self.tone.shared();
                let same = self.tone.tone.clone();
                self.tone.adopt(same, true);
            }
            (None, _) => self.tone.shared(),
        }
    }

    /// A track that can have a tone: made here, and not a MIDI track.
    fn takes_a_tone(t: &Track) -> bool {
        t.takes_a_tone()
    }

    /// Tells the audio thread which input is recorded: the armed track's, when it records an
    /// interface input as it is (a microphone), heard at the monitor level.
    fn follow_input(&mut self) {
        let id = self.rec.as_ref().map(|r| r.track).or(self.armed);
        let input = id.and_then(|id| self.song.as_ref()?.track(id)?.line_in).unwrap_or(0);
        let rig = &self.tone.rig;
        self.transport.set_line(input, if rig.monitor { 10f32.powf(rig.monitor_db / 20.0) } else { 0.0 });
    }

    /// Works out which takes should play through their track's tone and starts what is missing.
    fn reamp_check(&mut self) {
        let (Some(s), Some(dir)) = (self.song.clone(), self.song_dir.clone()) else { return };
        // An older take does not say how loud it was heard: the listening level now, kept.
        let level = self.tone.rig.monitor_db;
        let toned: Vec<u32> = s.tracks.iter().filter(|t| s.tone_of(t).is_some()).map(|t| t.id).collect();
        let unset = s.tracks.iter().any(|t| toned.contains(&t.id) && t.takes.iter().any(|k| k.di.is_some() && k.level_db.is_none()));
        if unset {
            let _ = self.edit(|song| {
                for t in song.tracks.iter_mut().filter(|t| toned.contains(&t.id)) {
                    for k in t.takes.iter_mut().filter(|k| k.di.is_some() && k.level_db.is_none()) {
                        k.level_db = Some(level);
                    }
                }
                Ok(())
            });
            if let (Some(s), true) = (&self.song, self.autosave)
                && let Err(e) = s.save(&dir)
            {
                log::error!("saving take levels: {e}");
            }
        }
        let s = self.song.clone().unwrap();
        self.reamp.check(&s, &dir, &self.album_dir, &self.tone.rig);
    }

    /// After a tone change: keeps it on the track whose tone is in use.
    fn keep_track_tone(&mut self) -> Result<(), Error> {
        let Some(id) = self.tone_track else { return Ok(()) };
        if self.song.as_ref().and_then(|s| s.track(id)).is_none() {
            self.tone_track = None;
            self.tone.shared();
            return Ok(());
        }
        let tone = self.tone.tone.clone();
        self.edit(|s| {
            s.set_tone(id, tone);
            Ok(())
        })?;
        self.reamp.touch(true);
        if let (Some(s), Some(dir), true) = (&self.song, &self.song_dir, self.autosave) {
            s.save(dir)?;
        }
        self.publish();
        Ok(())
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

    /// Drum kits of tracks with notes that are still loading their samples.
    fn kits_loading(&self) -> usize {
        let Some(s) = &self.song else { return 0 };
        s.tracks
            .iter()
            .filter(|t| !t.notes().is_empty())
            .filter(|t| self.players.get(&t.id).is_some_and(|p| p.status() == instrument::Status::Loading))
            .count()
    }

    /// Kit A/B is on: the kits play untouched ([`Command::CompareKit`]).
    pub fn kit_untouched(&self) -> bool {
        self.kit_untouched
    }

    /// The one kit change taken out right now ([`Command::CompareKit`] `without`), if any.
    pub fn kit_without(&self) -> Option<&str> {
        self.kit_without.as_ref().map(|(k, _)| k.as_str())
    }

    /// Drum tracks whose part is being rendered ahead, and how far through the song each is
    /// (0–1, from the start).
    pub fn rendering_tracks(&self) -> Vec<(u32, f32)> {
        let mut v: Vec<(u32, f32)> = self.frozen.iter().filter(|(_, f)| f.audio.is_none()).map(|(id, f)| (*id, f.progress())).collect();
        v.extend(self.reamp.busy_tracks().into_iter().map(|id| (id, 0.5)));
        v
    }
    /// Tracks that play live right now: a recorded track through its changed tone, a drum
    /// part through its changed kit mix, a track through its changed stack (see [`live`]). Their background render is on its way.
    pub fn live_tracks(&self) -> Vec<u32> {
        let (Some(s), state) = (&self.song, self.render.load()) else { return Vec::new() };
        let mut v: Vec<u32> = state.live_tones.iter().map(|t| t.owner).chain(state.live_drums.iter().map(|t| t.owner)).chain(state.live_strips.iter().filter(|t| !t.leaving).map(|t| t.owner)).filter_map(|o| s.tracks.get(o).map(|t| t.id)).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Tracks whose takes are being made again through a changed tone (they play through it
    /// live meanwhile, or as they were where that cannot be done).
    pub fn reamping_tracks(&self) -> Vec<u32> {
        self.reamp.busy_tracks()
    }

    /// What is still loading, for a loading indicator.
    pub fn loading(&self) -> Loading {
        let rendering = self.frozen.values().filter(|f| f.audio.is_none()).map(|f| f.progress()).reduce(f32::min);
        Loading { kits: self.kits_loading(), rendering, play_waiting: self.play_waiting }
    }

    /// Focus, while it is on ([`Command::KitFocus`]).
    pub fn kit_focus(&self) -> Option<KitFocus> {
        let f = self.focus.as_ref()?;
        Some(KitFocus {
            track: self.track_name(f.track),
            part: aquafire_studio_model::KIT_PARTS[f.part].to_string(),
            mic: f.mic.and_then(|i| f.play.clip.channels.get(i).cloned()),
            solo: f.solo,
            listen: f.listen,
            matched: f.matched,
            progress: f.play.progress(),
            raised_db: 20.0 * f.lift.max(1e-6).log10(),
        })
    }

    /// What the last change did to the focused drum, measured.
    pub fn kit_report(&self) -> Option<&focus::Report> {
        self.kit_report.as_ref().filter(|_| self.focus.is_some())
    }

    /// Each mic's share of its drum's sound on a drum track, dB (−120: silent), once measured.
    pub fn kit_shares(&self, track: u32) -> Option<&[f32; aquafire_studio_model::KIT_MICS]> {
        self.kit_shares.as_ref().filter(|(id, _)| *id == track).map(|(_, s)| s)
    }

    /// Whether a drum track's focus loop is there to play: "ready", "making" or why not.
    pub fn kit_focus_status(&self, track: u32) -> String {
        match self.focus_clips.get(&track) {
            Some((_, focus::Slot::Ready(..))) => "ready".into(),
            Some((_, focus::Slot::Failed(_, e))) => e.clone(),
            _ => "making".into(),
        }
    }

    /// A measurement is on its way: the screen should keep looking.
    pub fn kit_busy(&self) -> bool {
        self.kit_measuring || self.kit_measure.is_some() || self.focus_clips.values().any(|(_, s)| matches!(s, focus::Slot::Making(_)))
    }

    /// Whether a mix was kept as "before" for any drum track ([`Command::KitMark`]).
    pub fn kit_has_before(&self) -> bool {
        !self.kit_before.is_empty()
    }

    fn focus_clip(&self, track: u32) -> Option<Arc<focus::Clip>> {
        match self.focus_clips.get(&track) {
            Some((_, focus::Slot::Ready(_, c))) => Some(c.clone()),
            _ => None,
        }
    }

    /// The before and now mixes as Focus plays them (only the part's mics when soloed).
    fn focus_mixes(&self, f: &Focus) -> Option<(instrument::Mix, instrument::Mix)> {
        let now = self.song.as_ref()?.track(f.track)?.midi.as_ref()?.mix;
        let before = self.kit_before.get(&f.track).copied().unwrap_or(now);
        let only = |k: &aquafire_studio_model::KitMix| {
            let m = instrument::mix_of(k);
            // Alone: the one mic Focus is on, or else its part's own mics.
            match (f.solo, f.mic) {
                (true, Some(i)) => focus::only_mic(i, &m),
                (true, None) => focus::only(&f.play.clip, f.part, &m),
                _ => m,
            }
        };
        Some((only(&before), only(&now)))
    }

    /// Ends Focus. Its loop is let go of a moment later, off the audio thread.
    fn end_focus(&mut self) {
        if let Some(f) = self.focus.take() {
            let _ = std::thread::Builder::new().name("focus-drop".into()).spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(2));
                drop(f.play);
            });
        }
        self.kit_report = None;
    }

    /// Makes focus clips for kits that have loaded, and measures the kit mix once a change
    /// has rested a moment. True when what plays has to be published again.
    fn poll_focus(&mut self) -> bool {
        let mut publish = false;
        if self.focus.is_some() && self.transport.playing() {
            self.end_focus();
            publish = true;
        }
        while let Ok((id, key, r)) = self.focus_made.1.try_recv() {
            if let Some((_, slot)) = self.focus_clips.get_mut(&id).filter(|(_, s)| s.key() == key) {
                *slot = match r {
                    Ok(c) => focus::Slot::Ready(key, Arc::new(c)),
                    Err(e) => {
                        log::warn!("focus clip: {e}");
                        focus::Slot::Failed(key, e)
                    }
                };
            }
        }
        let Some(s) = self.song.clone() else {
            self.focus_clips.clear();
            return publish;
        };
        self.focus_clips.retain(|id, (kit, _)| self.players.get(id).is_some_and(|p| p.kit == *kit));
        let missing: Vec<(u32, PathBuf)> = self.players.iter().filter(|(_, p)| p.keys.is_none()).filter(|(id, p)| p.status() == instrument::Status::Ready && !self.focus_clips.contains_key(id)).map(|(id, p)| (*id, p.kit.clone())).collect();
        for (id, file) in missing {
            let folder = file.parent().map(Path::to_path_buf).unwrap_or_default();
            let kit = aquafire_studio_plugins::kit::kits_in(&folder).into_iter().find(|k| k.file == file).map(Ok).unwrap_or_else(|| aquafire_studio_plugins::read_kit(&file, None));
            let slot = match kit {
                Ok(kit) => {
                    let notes = s.track(id).map(|t| t.notes()).unwrap_or_default();
                    let ph = focus::phrases(&kit, &|n| notes.iter().filter(|x| x.key == n).count(), s.sample_rate);
                    let key = ph.key(&file, s.sample_rate);
                    focus::make(id, key, file.clone(), s.sample_rate, ph, self.focus_made.0.clone());
                    focus::Slot::Making(key)
                }
                Err(e) => focus::Slot::Failed(0, e),
            };
            self.focus_clips.insert(id, (file, slot));
        }
        while let Ok(a) = self.kit_measured.1.try_recv() {
            self.kit_measuring = false;
            self.kit_measured_key = a.key;
            self.kit_shares = Some((a.track, a.shares));
            if let Some(f) = &mut self.focus
                && f.track == a.track
                && a.report.as_ref().is_some_and(|r| r.part == aquafire_studio_model::KIT_PARTS[f.part])
            {
                f.match_gain = a.match_gain;
                f.play.set_match(if f.matched { a.match_gain } else { 1.0 });
                if f.lift != a.lift {
                    f.lift = a.lift;
                    publish = true;
                }
                self.kit_report = a.report;
            }
        }
        // Measure the focused track, or else the first drum track with a clip.
        let track = self.focus.as_ref().map(|f| f.track).or_else(|| s.tracks.iter().find(|t| self.focus_clip(t.id).is_some()).map(|t| t.id));
        let job = track.and_then(|id| {
            let clip = self.focus_clip(id)?;
            let mix = instrument::mix_of(&s.track(id)?.midi.as_ref()?.mix);
            let focus = self.focus.as_ref().and_then(|f| self.focus_mixes(f).map(|(a, b)| (a, b, f.part, f.mic)));
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            let solo = self.focus.as_ref().is_some_and(|f| f.solo);
            (id, Arc::as_ptr(&clip) as usize, format!("{mix:?}"), focus.as_ref().map(|f| format!("{f:?}")), solo).hash(&mut h);
            Some(focus::Job { track: id, clip, mix, focus, solo, key: h.finish() | 1 })
        });
        match job {
            Some(job) if job.key == self.kit_measured_key => self.kit_measure = None,
            Some(job) => {
                let since = match self.kit_measure {
                    Some((k, t)) if k == job.key => t,
                    _ => std::time::Instant::now(),
                };
                self.kit_measure = Some((job.key, since));
                if !self.kit_measuring && since.elapsed().as_secs_f32() > KIT_MEASURE_SETTLE_S {
                    self.kit_measuring = true;
                    let done = self.kit_measured.0.clone();
                    let spawned = std::thread::Builder::new().name("kit-measure".into()).spawn(move || {
                        let _ = done.send(focus::analyse(&job));
                    });
                    if spawned.is_err() {
                        self.kit_measuring = false;
                    }
                }
            }
            None => self.kit_measure = None,
        }
        publish
    }

    /// Call often (every UI frame): files finished takes into the song, ends a recording once its
    /// tail is in and a Listen once its take is over. Returns messages for the status line.
    pub fn poll(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        if self.play_waiting && (self.song.is_none() || self.kits_loading() == 0) {
            self.play_waiting = false;
            if self.song.is_some() {
                self.transport.set_playing(true);
                out.push("Drums loaded: playing".into());
            }
        }
        // The buffer changed (Record/Tone mode vs playback): reload kits for the new length.
        let block = self.transport.block();
        let mut rendered = block != 0 && self.players.values().any(|p| p.block != block);
        while let Ok((id, key, r)) = self.frozen_done.1.try_recv() {
            match (self.frozen.get_mut(&id), r) {
                (Some(f), Ok(a)) if f.key == key => {
                    f.audio = Some(Arc::new(a));
                    rendered = true;
                }
                (_, Err(e)) => log::warn!("drum part render: {e} (it plays live)"),
                _ => {}
            }
        }
        if self.drum_mix_at.is_some_and(|t| t.elapsed().as_secs_f32() > DRUM_MIX_SETTLE_S) {
            self.drum_mix_at = None;
            rendered = true;
        }
        if self.poll_focus() {
            rendered = true;
        }
        if self.eq.lock().unwrap().poll() {
            rendered = true;
        }
        for (id, audio) in self.reamp.finished() {
            self.takes.insert(id, audio);
            rendered = true;
        }
        for l in self.live_tones.values_mut() {
            if l.building() && l.poll() {
                rendered = true;
            }
        }
        for l in self.live_strips.values_mut() {
            l.poll();
            if l.left() {
                rendered = true;
            }
        }
        if self.reamp.due() {
            self.reamp_check();
        }
        if rendered {
            self.publish();
        }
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
        if let Some(rx) = self.midi_in.as_mut() {
            let sr = self.song.as_ref().map_or(48_000.0, |s| s.sample_rate as f64);
            let rec_track = self.rec.and_then(|r| self.song.as_ref().and_then(|s| s.track(r.track)));
            let (midi_rec, keys_rec) = (rec_track.is_some_and(|t| t.is_midi()), rec_track.is_some_and(|t| t.is_keys()));
            while let Ok((f, key, vel)) = rx.pop() {
                if !midi_rec {
                    continue;
                }
                let t = f as f64 / sr;
                if vel > 0 {
                    self.midi_take.push(Note { t_s: t, key, vel, len_s: 0.0, nudge_ms: 0.0 });
                } else if keys_rec && let Some(n) = self.midi_take.iter_mut().rev().find(|n| n.key == key && n.len_s == 0.0) {
                    // A key coming up: how long it was held (drums take no notice of it).
                    n.len_s = (t - n.t_s).max(0.02);
                }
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
                    let track = r.track;
                    let midi = self.song.as_ref().and_then(|s| s.track(track)).is_some_and(|t| t.is_midi());
                    if !midi && let Some(rc) = &self.recorder {
                        rc.stop();
                    }
                    self.rec = None;
                    if midi {
                        out.push(self.file_midi_take(track));
                    }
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
        // The lead-in is in the take, but only what was played of it is in the clip: the bars
        // before a punch-in stay as they were unless the player came in early.
        let lead_s = d.played_frame.map_or(d.lead_frames, |p| p.saturating_sub((0.03 * sr) as u64)).min(d.frames) as f64 / sr;
        let early_s = d.lead_frames as f64 / sr - lead_s;
        let take = Take {
            id,
            number: d.number,
            group: d.group,
            file: d.file,
            di: Some(d.di),
            start_s: d.start_frame as f64 / sr,
            len_s: d.frames as f64 / sr,
            lead_s,
            tone: self.tone.tone.name.clone(),
            // With monitoring off nothing was heard, so the file is silent: no key, and the
            // clean guitar is played through the tone instead.
            tone_key: self.tone.rig.monitor.then(|| tone::reamp_key(&self.tone.tone, s.bpm, self.tone.rig.monitor_db)),
            level_db: Some(self.tone.rig.monitor_db),
            peak_db: d.peak_db,
        };
        // The lead-in is in the take, but only what was played of it is in the clip: the bars
        // before a punch-in stay as they were unless the player came in early.
        let heard = self.tone.tone.clone();
        let longest = t.group(d.group).map(|k| k.len_s).fold(take.len_s, f64::max);
        let pick = take.len_s >= longest * 0.9;
        let (a, b) = (self.bar_of(take.start_s + lead_s), self.bar_of(take.end_s()));
        let mut label = format!("{}: take {} recorded (bars {a}–{b})", t.name, take.number);
        if early_s > 0.0 {
            label.push_str(&format!(", coming in {:.2} s early", early_s));
        }
        if !pick {
            label.push_str(", a short last pass: the full one before it still plays");
        }
        self.takes.insert((d.track, id), d.audio);
        let before = s.clone();
        let track = d.track;
        self.edit(|song| {
            let in_tone_group = song.track(track).is_some_and(|t| song.tone_group(t).is_some());
            let t = song.track_mut(track).unwrap();
            if pick {
                clip_edit::place(t.clips.get_or_insert_with(Vec::new), Clip::of_take(&take));
            }
            t.takes.push(take);
            // The track's sound from here on is what it was just recorded through.
            if t.tone.is_none() && t.takes_a_tone() && !in_tone_group {
                t.tone = Some(heard);
            }
            Ok(())
        })?;
        // A tuned track's new take plays tuned too.
        if let Some(report) = self.retune(track).ok().flatten() {
            label.push_str(&format!(", tuned ({report})"));
        }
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
                    let graded = t.grade(k.id).map(|g| format!(", graded {}", g.score)).unwrap_or_default();
                    format!("{} take {}: bars {}–{}, {:.1} s{plays}{graded}", t.name, k.number, fmt_bar(s.s_to_bar(k.start_s)), fmt_bar(s.s_to_bar(k.end_s())), k.len_s)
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
        let r = self.execute_one(cmd, who);
        self.follow_input();
        r
    }

    fn execute_one(&mut self, cmd: Command, who: Who) -> Result<String, Error> {
        if cmd.is_tone() {
            let said = self.apply_tone(&cmd)?;
            if !matches!(cmd, Command::SetMonitor { .. } | Command::SetInterfaceLevel { .. }) {
                self.keep_track_tone()?;
                // The track's takes play through the tone as it is now, from the next block.
                if self.tone_track.is_some() {
                    self.publish();
                }
            }
            return Ok(said);
        }
        let before = self.song.clone();
        let label = self.apply(&cmd)?;
        if cmd.is_setting() || matches!(cmd, Command::ComparePart { .. } | Command::CompareKit { .. } | Command::KitFocus { .. } | Command::KitListen { .. } | Command::KitMark) {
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
                    let loads_song = matches!(cmd, Command::ImportZip { .. } | Command::OpenSong { .. } | Command::NextSong | Command::PreviousSong);
                    if let (Some(b), false) = (before, loads_song) {
                        let gain_of = match &cmd {
                            Command::SetGain { track, .. } => Some(format!("gain:{}", track.to_lowercase())),
                            Command::SetPan { track, .. } => Some(format!("pan:{}", track.to_lowercase())),
                            Command::SetMasterGain { .. } => Some("master:gain".to_string()),
                            Command::SetMasterCompressor { on: None, threshold_db, ratio, attack_ms, release_ms, makeup_db } => Some(format!("master:comp:{}{}{}{}{}", threshold_db.is_some(), ratio.is_some(), attack_ms.is_some(), release_ms.is_some(), makeup_db.is_some())),
                            Command::SetMasterLimiter { on: None, push_db, ceiling_db, release_ms } => Some(format!("master:lim:{}{}{}", push_db.is_some(), ceiling_db.is_some(), release_ms.is_some())),
                            Command::SetTape { track, on: None, drive, saturation, bias, speed_ips: None, warmth, wow, flutter, hiss, mix, level_db, reset: false } => Some(format!("tape:{}:{}{}{}{}{}{}{}{}{}", track.to_lowercase(), drive.is_some(), saturation.is_some(), bias.is_some(), warmth.is_some(), wow.is_some(), flutter.is_some(), hiss.is_some(), mix.is_some(), level_db.is_some())),
                            Command::SetEq { track, on: None, gain_db: Some(_), bands: None, band: None, remove: false, clear: false, .. } => Some(format!("eq:{}:level", track.to_lowercase())),
                            Command::SetEq { track, on: None, gain_db: None, bands: None, band: Some(b), kind: None, band_on: None, remove: false, clear: false, .. } => Some(format!("eq:{}:{b}", track.to_lowercase())),
                            Command::SetDrumReverb { track, kind: None, amount, decay_s, predelay_ms, tone } => Some(format!("dverb:{}:{}{}{}{}", track.to_lowercase(), amount.is_some(), decay_s.is_some(), predelay_ms.is_some(), tone.is_some())),
                            Command::SetDrumShape { track, part, attack, sustain, ring_hz, ring_db, send, gate, squeeze } => Some(format!("dshape:{}:{}:{}{}{}{}{}{}{}", track.to_lowercase(), part.to_lowercase(), attack.is_some(), sustain.is_some(), ring_hz.is_some(), ring_db.is_some(), send.is_some(), gate.is_some(), squeeze.is_some())),
                            Command::SetKitMic { track, mic, level, mute: None, solo: None, flip: None, pan, model: None, distance: None, position: None } if level.is_some() != pan.is_some() => Some(format!("dmic:{}:{}:{}", track.to_lowercase(), mic.to_lowercase(), pan.is_some())),
                            Command::SetKitMic { track, mic, level: None, mute: None, solo: None, flip: None, pan: None, model: None, distance, position } if distance.is_some() || position.is_some() => Some(format!("dmic:{}:{}:place", track.to_lowercase(), mic.to_lowercase())),
                            Command::SetKitBus { track, drive, smash, room_m, width, room_size: None } => Some(format!("dbus:{}:{}{}{}{}", track.to_lowercase(), drive.is_some(), smash.is_some(), room_m.is_some(), width.is_some())),
                            Command::SetDrumMix { track, part, level, low, mid, high } => Some(format!("dmix:{}:{}:{}{}{}{}", track.to_lowercase(), part.to_lowercase(), level.is_some(), low.is_some(), mid.is_some(), high.is_some())),
                            Command::SetClickGain { .. } => Some("click:db".to_string()),
                            Command::SetRides { track, stroke: Some(k), .. } => Some(format!("rides:{}:{k}", track.to_lowercase())),
                            Command::SetCompressor { track, on: None, threshold_db, ratio, attack_ms, release_ms, makeup_db } => Some(format!("comp:{}:{}{}{}{}{}", track.to_lowercase(), threshold_db.is_some(), ratio.is_some(), attack_ms.is_some(), release_ms.is_some(), makeup_db.is_some())),
                            Command::SetSend { track, db: Some(_) } => Some(format!("send:{}", track.to_lowercase())),
                            Command::SetSpread { track, .. } => Some(format!("spread:{}", track.to_lowercase())),
                            Command::SetDeEsser { track, on: None, freq_hz, amount_db } => Some(format!("deess:{}:{}{}", track.to_lowercase(), freq_hz.is_some(), amount_db.is_some())),
                            Command::SetGate { track, on: None, threshold_db, range_db } => Some(format!("gate:{}:{}{}", track.to_lowercase(), threshold_db.is_some(), range_db.is_some())),
                            Command::SetEcho { track, on: None, beats, feedback, level_db, high_cut_hz, stereo: None } => Some(format!("echo:{}:{}{}{}{}", track.to_lowercase(), beats.is_some(), feedback.is_some(), level_db.is_some(), high_cut_hz.is_some())),
                            Command::SetReverb { kind: None, decay_s, predelay_ms, tone, level_db } => Some(format!("verb:{}{}{}{}", decay_s.is_some(), predelay_ms.is_some(), tone.is_some(), level_db.is_some())),
                            Command::EditNotes { track, stroke: Some(k), .. } => Some(format!("notes:{}:{k}", track.to_lowercase())),
                            Command::SetVelocity { track, .. } => Some(format!("vel:{}", track.to_lowercase())),
                            Command::SetNoteLength { track, .. } => Some(format!("len:{}", track.to_lowercase())),
                            Command::SetKeys { track, synth: None, sound: None, set: Some(m), reset: false } if m.len() == 1 => Some(format!("keys:{}:{}", track.to_lowercase(), m.keys().next().cloned().unwrap_or_default())),
                            Command::SetFeel { track, preset: None, .. } => Some(format!("feel:{}", track.to_lowercase())),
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
        // Nor are tones: each track keeps the one it has now.
        if let Some(now) = &self.song {
            let heard: Vec<(u32, Option<aquafire_studio_model::tone::Tone>)> = now.tracks.iter().filter(|t| t.takes_a_tone()).map(|t| (t.id, now.tone_of(t).cloned())).collect();
            if heard.iter().any(|(id, tone)| before.track(*id).is_some_and(|t| before.tone_of(t) != tone.as_ref())) {
                let b = Arc::make_mut(&mut before);
                for (id, tone) in heard {
                    match (b.track(id).and_then(|t| b.tone_group(t)).is_some(), tone) {
                        (true, Some(tone)) => b.set_tone(id, tone),
                        (true, None) => {}
                        (false, tone) => {
                            if let Some(t) = b.track_mut(id) {
                                t.tone = tone;
                            }
                        }
                    }
                }
            }
        }
        self.song = Some(before);
        if let (Some(s), Some(dir)) = (&self.song, &self.song_dir)
            && let Err(e) = s.save(dir) {
                log::error!("saving after undo: {e}");
            }
        // A tuned track's notes as they were: its corrected copy is made again if it went.
        let tuned: Vec<u32> = self.song.iter().flat_map(|s| s.tracks.iter().filter(|t| t.tune.is_some()).map(|t| t.id)).collect();
        for id in tuned {
            let _ = self.retune(id);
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
        next.settle_stacks(Some(&**s));
        // The same stack on a track and on its group would run twice.
        for t in &next.tracks {
            if let Some(gs) = next.stack_of(t)
                && gs.doubled(&Stack::of(t)).is_err()
                && !s.track(t.id).is_some_and(|o| s.stack_of(o).is_some_and(|g| g.doubled(&Stack::of(o)).is_err()))
            {
                let g = next.group_of(t).map(|g| g.name.clone()).unwrap_or_default();
                return Err(Error::Invalid(format!("{} would have the same stack of its own as group {g}, and run through it twice. Change it, or leave the track without one", t.name)));
            }
        }
        *s = Arc::new(next);
        // A group's stack can change the tone of the track in use from another track.
        if let Some(id) = self.tone_track
            && let Some(tone) = self.song.as_ref().and_then(|s| s.track(id).and_then(|t| s.tone_of(t)).cloned())
            && tone != self.tone.tone
        {
            self.tone.adopt(tone, true);
        }
        Ok(r)
    }

    /// The track or group a stack command names: a track by its exact name, else a group,
    /// else a track by part of its name.
    fn find_owner(song: &Song, name: &str) -> Result<Owner, Error> {
        let n = name.trim().to_lowercase();
        if let Some(t) = song.tracks.iter().find(|t| t.name.to_lowercase() == n || t.id.to_string() == n) {
            return Ok(Owner::Track(t.id));
        }
        if let Some(g) = song.groups.iter().find(|g| g.name.to_lowercase() == n) {
            return Ok(Owner::Group(g.id));
        }
        Self::find_track(song, name).map(Owner::Track)
    }

    /// The stack `o` has, and what to call it.
    fn stack_at(song: &Song, o: Owner) -> Result<(Stack, String), Error> {
        match o {
            Owner::Track(id) => {
                let t = song.track(id).ok_or(Error::NoSong)?;
                let mut s = Stack::of(t);
                s.tone = song.tone_of(t).cloned();
                Ok((s, t.name.clone()))
            }
            Owner::Group(id) => {
                let g = song.group(id).ok_or(Error::NoSong)?;
                let s = g.stack.clone().ok_or_else(|| Error::Invalid(format!("group {} has no stack", g.name)))?;
                Ok((s, format!("group {}", g.name)))
            }
        }
    }

    /// Makes `stack` the stack of `to`; says where it went and what it doubles.
    fn put_stack(&mut self, stack: Stack, to: Owner) -> Result<String, Error> {
        let said = self.edit(|s| match to {
            Owner::Track(id) => {
                let t = s.track_mut(id).unwrap();
                if t.midi.is_some() {
                    return Err(Error::Invalid(format!("{} is not an audio track", t.name)));
                }
                t.set_own_stack(&stack);
                Ok(t.name.clone())
            }
            Owner::Group(id) => {
                let g = s.group_mut(id).unwrap();
                let mut stack = stack.clone();
                // A stack without a tone leaves the group's tone as it is.
                if stack.tone.is_none() {
                    stack.tone = g.stack.as_ref().and_then(|s| s.tone.clone());
                }
                g.stack = Some(stack);
                Ok(format!("group {}", g.name))
            }
        })?;
        self.reamp.touch(true);
        let ids: Vec<u32> = match to {
            Owner::Track(id) => vec![id],
            Owner::Group(g) => self.song.as_ref().map(|s| s.members(g).map(|t| t.id).collect()).unwrap_or_default(),
        };
        Ok(said + &self.stack_notes(&ids))
    }

    /// ". Mind: X runs through two tape machines…" for those of `ids` that double something.
    fn stack_notes(&self, ids: &[u32]) -> String {
        let Some(s) = &self.song else { return String::new() };
        let w: Vec<String> = s.stack_warnings().into_iter().filter(|(id, _)| ids.contains(id)).map(|(_, w)| w).collect();
        if w.is_empty() { String::new() } else { format!(". Mind: {}", w.join("; ")) }
    }

    /// The tape, EQ and compressor a strip command changes: a track's own, or a group's
    /// stack (made if the group has none yet).
    fn strip_of<'a>(s: &'a mut Song, name: &str) -> Result<(&'a mut aquafire_studio_model::Tape, &'a mut aquafire_studio_model::Eq, &'a mut aquafire_studio_model::Compressor, String), Error> {
        match Self::find_owner(s, name)? {
            Owner::Track(id) => {
                let t = s.track_mut(id).unwrap();
                let name = t.name.clone();
                Ok((&mut t.tape, &mut t.eq, &mut t.strip.comp, name))
            }
            Owner::Group(id) => {
                let g = s.group_mut(id).unwrap();
                let name = format!("Group {}", g.name);
                let st = g.stack.get_or_insert_with(Stack::default);
                Ok((&mut st.tape, &mut st.eq, &mut st.comp, name))
            }
        }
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
            Command::ImportZip { path, album } => {
                self.may_leave_song()?;
                let file = path.file_name().and_then(|f| f.to_str()).unwrap_or("zip").to_string();
                let title = project::title_from_zip_name(&file);
                if self.album_dir.join(&title).join(aquafire_studio_model::SONG_FILE).is_file() {
                    return Err(Error::Invalid(format!("{title} is already in the library: open it instead (importing again would replace everything done to it)")));
                }
                // Where it goes is settled before anything is copied.
                let mut lib = self.library();
                let here = self.song_folder().and_then(|f| lib.album_of(&f).map(|a| a.name.clone()));
                let to = album.clone().or(here);
                if let Some(a) = &to {
                    lib.find(a).map_err(Error::Invalid)?;
                }
                let (dir, mut song) = project::import_zip(path, &self.album_dir)?;
                song.album = lib.add_song(&title, to.as_deref()).map_err(Error::Invalid)?;
                lib.save(&self.album_dir).map_err(Error::Invalid)?;
                let n = song.tracks.len();
                self.leave_song();
                self.open_loaded(dir, song)?;
                self.analyze_sync()?;
                format!("Imported {n} stems from {file}")
            }
            Command::OpenSong { path } => {
                let dir = if path.join(aquafire_studio_model::SONG_FILE).is_file() {
                    path.clone()
                } else {
                    let name = path.to_str().unwrap_or_default();
                    self.album_dir.join(self.library().song(name).map_err(Error::Invalid)?)
                };
                self.open_dir(&dir)?
            }
            Command::NextSong | Command::PreviousSong => {
                let step = if matches!(cmd, Command::NextSong) { 1 } else { -1 };
                let here = self.song_folder().ok_or(Error::NoSong)?;
                let lib = self.library();
                let Some(next) = lib.neighbour(&here, step) else {
                    let album = lib.album_of(&here).map(|a| a.name.clone()).unwrap_or_default();
                    return Err(Error::Invalid(format!("{here} is the {} song on {album}", if step > 0 { "last" } else { "first" })));
                };
                self.open_dir(&self.album_dir.join(next))?
            }
            Command::NewAlbum { name } => {
                let mut lib = self.library();
                let name = lib.new_album(name).map_err(Error::Invalid)?;
                lib.save(&self.album_dir).map_err(Error::Invalid)?;
                format!("New album: {name}")
            }
            Command::RenameAlbum { album, name } => {
                let mut lib = self.library();
                let (old, new) = lib.rename_album(album, name).map_err(Error::Invalid)?;
                lib.save(&self.album_dir).map_err(Error::Invalid)?;
                self.follow_album()?;
                format!("Album {old} is now {new}")
            }
            Command::DeleteAlbum { album } => {
                let mut lib = self.library();
                let name = lib.delete_album(album).map_err(Error::Invalid)?;
                lib.save(&self.album_dir).map_err(Error::Invalid)?;
                format!("Removed the empty album {name}")
            }
            Command::MoveSong { song, album, position } => {
                let mut lib = self.library();
                let song = lib.song(song).map_err(Error::Invalid)?;
                let (to, n) = lib.move_song(&song, album.as_deref(), *position).map_err(Error::Invalid)?;
                lib.save(&self.album_dir).map_err(Error::Invalid)?;
                self.follow_album()?;
                format!("{song} is song {n} on {to}")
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
            Command::SetEq { track, on, gain_db, bands, band, kind, hz, db, q, band_on, remove, clear } => {
                use aquafire_studio_model::{BandKind, eq::{EqEdit, MAX_BANDS}};
                let kind = match kind {
                    Some(k) => Some(BandKind::parse(k).ok_or_else(|| Error::Invalid(format!("no band kind called {k}: low_cut, low_shelf, bell, high_shelf, high_cut, notch")))?),
                    None => None,
                };
                if bands.as_ref().is_some_and(|b| b.len() > MAX_BANDS) {
                    return Err(Error::Invalid(format!("an EQ has at most {MAX_BANDS} bands")));
                }
                let change = EqEdit { on: *on, gain_db: *gain_db, bands: bands.clone(), band: *band, kind, hz: *hz, db: *db, q: *q, band_on: *band_on, remove: *remove, clear: *clear };
                let (name, text) = self.edit(|s| {
                    // "master" is the mix's own EQ (unless a track has that name).
                    let (eq, name) = match Self::find_owner(s, track) {
                        Err(_) if track.trim().eq_ignore_ascii_case("master") => (&mut s.master.eq, "Master".to_string()),
                        r => {
                            r?;
                            let (_, eq, _, name) = Self::strip_of(s, track)?;
                            (eq, name)
                        }
                    };
                    eq.edit(&name, MAX_BANDS, &change).map_err(Error::Invalid)?;
                    Ok((name, eq.summary()))
                })?;
                format!("{name} EQ: {text}")
            }
            Command::SetTape { track, on, drive, saturation, bias, speed_ips, warmth, wow, flutter, hiss, mix, level_db, reset } => {
                let (name, text) = self.edit(|s| {
                    let (own, _, _, name) = Self::strip_of(s, track)?;
                    let mut tape = if *reset { aquafire_studio_model::Tape { on: own.on, ..Default::default() } } else { own.clone() };
                    if let Some(v) = on {
                        tape.on = *v;
                    }
                    for (knob, v) in [(&mut tape.drive, drive), (&mut tape.saturation, saturation), (&mut tape.bias, bias), (&mut tape.speed_ips, speed_ips), (&mut tape.warmth, warmth), (&mut tape.wow, wow), (&mut tape.flutter, flutter), (&mut tape.hiss, hiss), (&mut tape.mix, mix), (&mut tape.level_db, level_db)] {
                        if let Some(v) = v.filter(|v| v.is_finite()) {
                            *knob = v;
                        }
                    }
                    *own = tape.clamped();
                    Ok((name, own.summary()))
                })?;
                format!("{name} tape: {text}")
            }
            Command::SetPan { track, pan } => {
                let (name, p) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    t.pan = if pan.is_finite() { pan.clamp(-1.0, 1.0) } else { 0.0 };
                    Ok((t.name.clone(), t.pan))
                })?;
                format!("{name} panned {}", aquafire_studio_model::pan_label(p))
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
                let first = self.song.as_ref().ok_or(Error::NoSong)?.first_line();
                if v.iter().any(|s| s.end_bar <= s.start_bar || s.start_bar < first - 1e-6 || !s.start_bar.is_finite() || !s.end_bar.is_finite()) {
                    return Err(Error::Invalid(format!("each section needs start_bar < end_bar, and none can start before the song does ({first:.3})")));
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
                let bar = snap.apply(s.s_to_bar(t), bpb).max(s.first_line());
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
            Command::AddSection { at_bar, name } => {
                // Bar 0 is the lead-in: anywhere before bar 1.
                let t = if is_very_start(at_bar) { 0.0 } else { self.pos_s(at_bar)? };
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let bpb = s.beats_per_bar;
                let name = name.trim().to_string();
                if name.is_empty() {
                    return Err(Error::Invalid("the new section needs a name".into()));
                }
                if s.sections.iter().any(|x| x.name.eq_ignore_ascii_case(&name)) {
                    return Err(Error::Invalid(format!("there is already a section called “{name}”")));
                }
                let last = (s.bar_count() as f64 + 1.0).max(s.sections.iter().map(|x| x.end_bar).fold(1.0, f64::max));
                let bar = s.s_to_bar(t).clamp(s.first_line(), last);
                if let Some(x) = s.sections.iter().find(|x| x.start_bar - 1e-6 <= bar && bar < x.end_bar - 1e-6) {
                    return Err(Error::Invalid(format!("{} is already in {}; split that section instead", fmt_position(bar, bpb), x.name)));
                }
                let start = s.sections.iter().map(|x| x.end_bar).filter(|e| *e <= bar + 1e-6).fold(s.first_line(), f64::max);
                let end = s.sections.iter().map(|x| x.start_bar).filter(|a| *a > bar + 1e-6).fold(last, f64::min);
                if end - start < 1e-6 {
                    return Err(Error::Invalid("there is no room for a section there".into()));
                }
                let sec = self.edit(|song| {
                    let sec = Section { name: name.clone(), start_bar: start, end_bar: end, note: String::new() };
                    song.sections.push(sec.clone());
                    song.sections.sort_by(|a, b| a.start_bar.total_cmp(&b.start_bar));
                    Ok(sec)
                })?;
                format!("New section {name}: {}", sec.span(bpb))
            }
            Command::MoveSectionEdge { name, edge, to_bar, snap } => {
                let t = self.pos_s(to_bar)?;
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let bpb = s.beats_per_bar;
                let i = s.sections.iter().position(|x| x.name.eq_ignore_ascii_case(name)).ok_or_else(|| Error::NoSection(name.clone()))?;
                let start = *edge == SectionEdge::Start;
                let bar = snap.apply(s.s_to_bar(t), bpb).max(s.first_line());
                let min_len = section_min_len(*snap, bpb);
                let (lo, hi, nb) = aquafire_studio_model::section_edge_range(&s.sections, i, start, s.first_line(), s.bar_count() as f64 + 1.0, min_len);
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
            Command::SetMasterCompressor { on, threshold_db, ratio, attack_ms, release_ms, makeup_db } => {
                let c = self.edit(|s| {
                    let c = &mut s.master.compressor;
                    if let Some(v) = on {
                        c.on = *v;
                    }
                    for (to, v) in [(&mut c.threshold_db, threshold_db), (&mut c.ratio, ratio), (&mut c.attack_ms, attack_ms), (&mut c.release_ms, release_ms), (&mut c.makeup_db, makeup_db)] {
                        if let Some(v) = v.filter(|v| v.is_finite()) {
                            *to = v;
                        }
                    }
                    *c = c.clamped();
                    Ok(*c)
                })?;
                format!("Master compressor: {}", c.summary())
            }
            Command::SetRides { track, points, .. } => {
                let (name, text) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let mut rides = Vec::with_capacity(points.len());
                    for p in points {
                        let t_s = resolve_pos(s, &p.at).map_err(Error::Invalid)?;
                        rides.push(aquafire_studio_model::Ride { t_s: t_s.min(s.length_s), db: p.db });
                    }
                    let t = s.track_mut(id).unwrap();
                    t.strip.rides = rides;
                    t.strip.tidy();
                    Ok((t.name.clone(), t.strip.summary()))
                })?;
                format!("{name} volume: {text}")
            }
            Command::RideVolume { track, from, to, from_db, to_db } => {
                let (name, a, b) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let (a, b) = (resolve_pos(s, from).map_err(Error::Invalid)?, resolve_pos(s, to).map_err(Error::Invalid)?);
                    if b <= a {
                        return Err(Error::Invalid("the ride's end has to be after its start".into()));
                    }
                    if !to_db.is_finite() || from_db.is_some_and(|v| !v.is_finite()) {
                        return Err(Error::Invalid("the ride's levels have to be numbers (dB)".into()));
                    }
                    let clamp = |v: f32| v.clamp(aquafire_studio_model::RIDE_OFF_DB, aquafire_studio_model::RIDE_MAX_DB);
                    let t = s.track_mut(id).unwrap();
                    let a_db = clamp(from_db.unwrap_or_else(|| t.strip.ride_db(a)));
                    t.strip.ride(aquafire_studio_model::Ride { t_s: a, db: a_db }, aquafire_studio_model::Ride { t_s: b, db: clamp(*to_db) });
                    Ok((t.name.clone(), a_db, clamp(*to_db)))
                })?;
                let say = |v: f32| if v <= aquafire_studio_model::RIDE_OFF_DB { "silence".to_string() } else { format!("{v:+.1} dB") };
                format!("{name} volume rides from {} to {}", say(a), say(b))
            }
            Command::RideSend { track, from, to, from_db, to_db } => {
                let (name, a, b) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let (a, b) = (resolve_pos(s, from).map_err(Error::Invalid)?, resolve_pos(s, to).map_err(Error::Invalid)?);
                    if b <= a {
                        return Err(Error::Invalid("the swell's end has to be after its start".into()));
                    }
                    if !to_db.is_finite() || from_db.is_some_and(|v| !v.is_finite()) {
                        return Err(Error::Invalid("the swell's levels have to be numbers (dB)".into()));
                    }
                    let clamp = |v: f32| v.clamp(aquafire_studio_model::RIDE_OFF_DB, aquafire_studio_model::SEND_RIDE_MAX_DB);
                    let t = s.track_mut(id).unwrap();
                    if t.is_midi() {
                        return Err(Error::Invalid(format!("{} plays notes: the send can be moved through the song on an audio track only", t.name)));
                    }
                    if t.strip.send_db.is_none() {
                        return Err(Error::Invalid(format!("{} has no reverb send to move: give it one first (set_send)", t.name)));
                    }
                    let a_db = clamp(from_db.unwrap_or_else(|| t.strip.send_ride_db(a)));
                    t.strip.ride_send(aquafire_studio_model::Ride { t_s: a, db: a_db }, aquafire_studio_model::Ride { t_s: b, db: clamp(*to_db) });
                    Ok((t.name.clone(), a_db, clamp(*to_db)))
                })?;
                let say = |v: f32| if v <= aquafire_studio_model::RIDE_OFF_DB { "shut".to_string() } else { format!("{v:+.1} dB") };
                format!("{name} reverb send rides from {} to {} (on top of its send)", say(a), say(b))
            }
            Command::SetSendRides { track, points } => {
                let (name, n) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let mut rides = Vec::with_capacity(points.len());
                    for p in points {
                        let t_s = resolve_pos(s, &p.at).map_err(Error::Invalid)?;
                        rides.push(aquafire_studio_model::Ride { t_s: t_s.min(s.length_s), db: p.db });
                    }
                    let t = s.track_mut(id).unwrap();
                    if t.is_midi() && !rides.is_empty() {
                        return Err(Error::Invalid(format!("{} plays notes: the send can be moved through the song on an audio track only", t.name)));
                    }
                    t.strip.send_rides = rides;
                    t.strip.tidy();
                    Ok((t.name.clone(), t.strip.send_rides.len()))
                })?;
                if n == 0 { format!("{name} reverb send: steady") } else { format!("{name} reverb send: {n} points") }
            }
            Command::SetCompressor { track, on, threshold_db, ratio, attack_ms, release_ms, makeup_db } => {
                let (name, c) = self.edit(|s| {
                    let (_, _, c, name) = Self::strip_of(s, track)?;
                    if let Some(v) = on {
                        c.on = *v;
                    }
                    for (to, v) in [(&mut c.threshold_db, threshold_db), (&mut c.ratio, ratio), (&mut c.attack_ms, attack_ms), (&mut c.release_ms, release_ms), (&mut c.makeup_db, makeup_db)] {
                        if let Some(v) = v.filter(|v| v.is_finite()) {
                            *to = v;
                        }
                    }
                    *c = c.clamped();
                    Ok((name, *c))
                })?;
                format!("{name} compressor: {}", c.summary())
            }
            Command::SetSpread { track, percent } => {
                if !(0.0..=100.0).contains(percent) {
                    return Err(Error::Invalid("percent is 0 (as it is) to 100".into()));
                }
                let name = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    t.strip.spread = percent / 100.0;
                    t.strip.tidy();
                    Ok(t.name.clone())
                })?;
                if *percent > 0.0 { format!("{name} spread {percent:.0}%") } else { format!("{name} spread off") }
            }
            Command::SetDeEsser { track, on, freq_hz, amount_db } => {
                let (name, d) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    if t.is_midi() {
                        return Err(Error::Invalid(format!("{} plays notes: a de-esser is for a voice", t.name)));
                    }
                    if *on == Some(false) {
                        t.strip.deess = None;
                    } else {
                        let mut d = t.strip.deess.unwrap_or_default();
                        d.freq_hz = freq_hz.unwrap_or(d.freq_hz);
                        d.amount_db = amount_db.unwrap_or(d.amount_db);
                        t.strip.deess = Some(d);
                    }
                    t.strip.tidy();
                    Ok((t.name.clone(), t.strip.deess))
                })?;
                match d {
                    Some(d) => format!("{name} de-esser: up to {:.1} dB off above {:.0} Hz", d.amount_db, d.freq_hz),
                    None => format!("{name} de-esser off"),
                }
            }
            Command::SetGate { track, on, threshold_db, range_db } => {
                let (name, g) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    if *on == Some(false) {
                        t.strip.gate = None;
                    } else {
                        let mut g = t.strip.gate.unwrap_or_default();
                        g.threshold_db = threshold_db.unwrap_or(g.threshold_db);
                        g.range_db = range_db.unwrap_or(g.range_db);
                        t.strip.gate = Some(g);
                    }
                    t.strip.tidy();
                    Ok((t.name.clone(), t.strip.gate))
                })?;
                match g {
                    Some(g) => format!("{name} gate: up to {:.0} dB down under {:.0} dB", g.range_db, g.threshold_db),
                    None => format!("{name} gate off"),
                }
            }
            Command::SetEcho { track, on, beats, feedback, level_db, high_cut_hz, stereo } => {
                let (name, e) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    if *on == Some(false) {
                        t.strip.echo = None;
                    } else {
                        let mut e = t.strip.echo.unwrap_or_default();
                        e.beats = beats.unwrap_or(e.beats);
                        e.feedback = feedback.unwrap_or(e.feedback);
                        e.level_db = level_db.unwrap_or(e.level_db);
                        e.high_cut_hz = high_cut_hz.unwrap_or(e.high_cut_hz);
                        e.stereo = stereo.unwrap_or(e.stereo);
                        t.strip.echo = Some(e);
                    }
                    t.strip.tidy();
                    Ok((t.name.clone(), t.strip.echo))
                })?;
                match e {
                    Some(e) => format!("{name} echo: {}, feedback {:.0}%, {:+.1} dB, repeats cut above {:.0} Hz{}", e.note(), e.feedback * 100.0, e.level_db, e.high_cut_hz, if e.stereo { ", side to side" } else { "" }),
                    None => format!("{name} echo off"),
                }
            }
            Command::SetSend { track, db } => {
                let (name, v) = self.edit(|s| {
                    let id = Self::find_track(s, track)?;
                    let t = s.track_mut(id).unwrap();
                    t.strip.send_db = *db;
                    t.strip.tidy();
                    Ok((t.name.clone(), t.strip.send_db))
                })?;
                match v {
                    Some(v) => format!("{name} reverb send {v:+.1} dB"),
                    None => format!("{name} reverb send off"),
                }
            }
            Command::SetReverb { kind, decay_s, predelay_ms, tone, level_db } => {
                let r = self.edit(|s| {
                    let r = &mut s.reverb;
                    if let Some(k) = kind {
                        let k = aquafire_studio_model::ReverbKind::parse(k).ok_or_else(|| Error::Invalid(format!("no reverb called \"{k}\": room, plate, hall, chamber or gated")))?;
                        if k != r.kind {
                            (r.kind, (r.decay_s, r.predelay_ms)) = (k, k.defaults());
                        }
                    }
                    for (to, v) in [(&mut r.decay_s, decay_s), (&mut r.predelay_ms, predelay_ms), (&mut r.tone, tone), (&mut r.level_db, level_db)] {
                        if let Some(v) = v.filter(|v| v.is_finite()) {
                            *to = v;
                        }
                    }
                    *r = r.clamped();
                    Ok(*r)
                })?;
                format!("Reverb: {}", r.summary())
            }
            Command::SetMasterLimiter { on, push_db, ceiling_db, release_ms } => {
                let l = self.edit(|s| {
                    let l = &mut s.master.limiter;
                    if let Some(v) = on {
                        l.on = *v;
                    }
                    if let Some(v) = push_db.filter(|v| v.is_finite()) {
                        l.push_db = v;
                    }
                    if let Some(v) = ceiling_db.filter(|v| v.is_finite()) {
                        l.ceiling_db = v;
                    }
                    if let Some(v) = release_ms.filter(|v| v.is_finite()) {
                        l.release_ms = v;
                    }
                    *l = l.clamped();
                    Ok(*l)
                })?;
                format!("Master limiter: {}", l.summary())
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
                let first = self.song.as_ref().ok_or(Error::NoSong)?.first_line();
                if end_bar <= start_bar || *start_bar < first - 1e-6 || !start_bar.is_finite() || !end_bar.is_finite() {
                    return Err(Error::Invalid("loop needs start_bar < end_bar, and can't start before the song does".into()));
                }
                self.set_loop(Some((*start_bar, *end_bar)))?;
                let bpb = self.song.as_ref().map(|s| s.beats_per_bar).unwrap_or(4);
                let x = Section { name: String::new(), start_bar: *start_bar, end_bar: *end_bar, note: String::new() };
                format!("Loop {}", x.span(bpb))
            }
            Command::LoopSection { name, to } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let find = |n: &String| s.sections.iter().find(|x| x.name.eq_ignore_ascii_case(n)).cloned().ok_or_else(|| Error::NoSection(n.clone()));
                let sec = find(name)?;
                let bpb = s.beats_per_bar;
                match to.as_ref().map(find).transpose()? {
                    Some(end) => {
                        let x = Section { name: String::new(), start_bar: sec.start_bar.min(end.start_bar), end_bar: sec.end_bar.max(end.end_bar), note: String::new() };
                        let (first, last) = if sec.start_bar <= end.start_bar { (&sec.name, &end.name) } else { (&end.name, &sec.name) };
                        let said = format!("Loop {first} to {last} {}", x.span(bpb));
                        self.set_loop(Some((x.start_bar, x.end_bar)))?;
                        said
                    }
                    None => {
                        self.set_loop(Some((sec.start_bar, sec.end_bar)))?;
                        format!("Loop {} {}", sec.name, sec.span(bpb))
                    }
                }
            }
            Command::ClearLoop => {
                self.set_loop(None)?;
                "Loop off".into()
            }
            Command::Locate { bar } => {
                // Bar 0 means the very start, however long the song runs before bar 1 (a bar
                // back from bar 1 is not the start when the lead-in is longer than a bar).
                let t = if is_very_start(bar) { 0.0 } else { self.pos_s(bar)? };
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                self.transport.locate((t.max(0.0) * s.sample_rate as f64) as u64);
                format!("Go to bar {}", self.bar_of(t))
            }
            Command::Play => {
                if self.kits_loading() > 0 {
                    self.play_waiting = true;
                    return Ok("Play: waiting for the drums to load".into());
                }
                self.transport.set_playing(true);
                "Play".into()
            }
            Command::Stop => {
                self.play_waiting = false;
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
            Command::TrackTone { track } => match track.as_deref().map(str::trim).filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("none")) {
                None => {
                    self.follow_tone(None);
                    format!("Shared tone: {}", self.tone.tone.name)
                }
                Some(name) => {
                    let s = self.song.as_ref().ok_or(Error::NoSong)?;
                    let id = Self::find_track(s, name)?;
                    let t = s.track(id).unwrap();
                    if !Self::takes_a_tone(t) {
                        return Err(Error::Invalid(format!("{} is not a track recorded here, so it has no tone", t.name)));
                    }
                    let own = s.tone_of(t).is_some();
                    self.follow_tone(Some(id));
                    format!("{}: {}", self.track_name(id), if own { "its own tone" } else { "the shared tone until something is changed" })
                }
            },
            Command::ClearTrackTone { track } => {
                let id = Self::find_track(self.song.as_ref().ok_or(Error::NoSong)?, track)?;
                let group = self.edit(|s| {
                    if let Some(g) = s.track(id).and_then(|t| s.tone_group(t)) {
                        return Err(Error::Invalid(format!("its tone belongs to group {}'s stack: own_tone gives it one of its own", g.name)));
                    }
                    let group = s.track(id).and_then(|t| s.group_tone(t)).map(|g| g.name.clone());
                    let t = s.track_mut(id).unwrap();
                    if t.tone.take().is_none() {
                        return Err(Error::Invalid(format!("{} has no tone of its own", t.name)));
                    }
                    Ok(group)
                })?;
                // Under a group's tone the edit has already made that the tone in use.
                if self.tone_track == Some(id) && group.is_none() {
                    self.tone.shared();
                    let same = self.tone.tone.clone();
                    self.tone.adopt(same, true);
                }
                self.reamp.touch(true);
                match group {
                    Some(g) => format!("{} plays group {g}'s tone again", self.track_name(id)),
                    None => format!("{} plays the shared tone again", self.track_name(id)),
                }
            }
            Command::SetTrackInput { track, input } => {
                let id = Self::find_track(self.song.as_ref().ok_or(Error::NoSong)?, track)?;
                if self.rec.is_some() {
                    return Err(Error::Invalid("stop recording first".into()));
                }
                let input = input.filter(|n| *n > 0);
                if input.is_some_and(|n| n > 8) {
                    return Err(Error::Invalid("input is 1 to 8, or null for the guitar input through the tone".into()));
                }
                self.edit(|s| {
                    let t = s.track_mut(id).unwrap();
                    if t.source != Source::Recorded || t.midi.is_some() {
                        return Err(Error::Invalid(format!("{} is not an audio track recorded here", t.name)));
                    }
                    t.line_in = input;
                    Ok(())
                })?;
                if self.tone_track == Some(id) && input.is_some() {
                    self.follow_tone(None);
                }
                match input {
                    Some(n) => format!("{} records input {n} as it is, with no amp", self.track_name(id)),
                    None => format!("{} records the guitar input through its tone", self.track_name(id)),
                }
            }
            Command::OwnTone { track } => {
                let id = Self::find_track(self.song.as_ref().ok_or(Error::NoSong)?, track)?;
                let group = self.edit(|s| {
                    let t = s.track(id).unwrap();
                    if !t.takes_a_tone() {
                        return Err(Error::Invalid(format!("{} is not a track recorded here, so it has no tone", t.name)));
                    }
                    if t.tone.is_some() {
                        return Err(Error::Invalid(format!("{} already has its own tone", t.name)));
                    }
                    let Some(g) = s.group_tone(t) else {
                        return Err(Error::Invalid(format!("{} is not under a group stack with a tone: track_tone and a tone change give it its own", t.name)));
                    };
                    let (name, tone) = (g.name.clone(), g.stack.as_ref().and_then(|k| k.tone.clone()));
                    s.track_mut(id).unwrap().tone = tone;
                    Ok(name)
                })?;
                format!("{} has its own tone, a copy of group {group}'s: changes to it stay on this track", self.track_name(id))
            }
            Command::SetLoopGap { beats } => {
                if !beats.is_finite() || *beats < 0.0 || *beats > 16.0 {
                    return Err(Error::Invalid("the gap is 0 to 16 beats".into()));
                }
                let beats = (*beats * 4.0).round() / 4.0;
                self.edit(|s| {
                    s.practice.loop_gap_beats = beats;
                    Ok(())
                })?;
                match beats {
                    b if b == 0.0 => "No gap between loop passes".to_string(),
                    b if b == 1.0 => "1 beat between loop passes".to_string(),
                    b => format!("{b} beats between loop passes"),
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
                let db = db.clamp(aquafire_studio_model::PART_OFF_DB, 0.0);
                self.edit(|s| {
                    s.practice.part_db = db;
                    Ok(())
                })?;
                self.comparing = false;
                if db <= aquafire_studio_model::PART_OFF_DB { "Part muted while practising".into() } else { format!("Part at {db:+.0} dB while practising") }
            }
            Command::SetSpeed { percent } => {
                if !percent.is_finite() {
                    return Err(Error::Invalid("speed must be a number of percent".into()));
                }
                let sp = (percent / 100.0).clamp(aquafire_studio_model::SPEED_MIN, 1.0);
                self.edit(|s| {
                    s.practice.speed = sp;
                    Ok(())
                })?;
                format!("Speed {:.0}%", sp * 100.0)
            }
            Command::CompareKit { on: true, before: true, .. } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let was: Vec<(u32, aquafire_studio_model::KitMix)> = s.tracks.iter().filter_map(|t| self.kit_before.get(&t.id).map(|k| (t.id, *k))).collect();
                if was.is_empty() {
                    return Err(Error::Invalid("there is no \"before\" yet: Focus a drum (kit_focus) or keep the mix as it is now (kit_mark) first".into()));
                }
                self.kit_untouched = false;
                self.kit_without = Some(("before".into(), was));
                "Hearing the kit as it was before".into()
            }
            Command::KitFocus { track, part, mic, on, solo } => {
                if !*on {
                    let was = self.focus.is_some();
                    self.end_focus();
                    return Ok(if was { "Focus off".into() } else { "Focus was off".into() });
                }
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let id = match track {
                    Some(t) => self.drum_track(t)?,
                    None => s.tracks.iter().find(|t| t.is_drums()).map(|t| t.id).ok_or_else(|| Error::Invalid("this song has no drum track".into()))?,
                };
                if self.transport.playing() {
                    return Err(Error::Invalid("stop the song first: Focus plays one drum alone".into()));
                }
                let clip = match self.focus_clips.get(&id) {
                    Some((_, focus::Slot::Ready(_, c))) => c.clone(),
                    Some((_, focus::Slot::Failed(_, e))) => return Err(Error::Invalid(format!("the focus loop could not be made: {e}"))),
                    _ => return Err(Error::Invalid("the focus loop is still being made (a few seconds after the kit has loaded): try again in a moment".into())),
                };
                let mic_at = match mic {
                    Some(m) => Some(clip.channels.iter().position(|c| c.eq_ignore_ascii_case(m.trim())).ok_or_else(|| Error::Invalid(format!("the kit has no mic called {m} (it has {})", clip.channels.join(", "))))?),
                    None => None,
                };
                let part_at = match (mic_at, part) {
                    (Some(i), _) => clip.part_of(i),
                    (None, Some(p)) => aquafire_studio_model::KitMix::part_index(p).ok_or_else(|| Error::Invalid(format!("there is no drum part {p} (try {})", aquafire_studio_model::KIT_PARTS.join(", "))))?,
                    (None, None) => self.focus.as_ref().filter(|f| f.track == id).map(|f| f.part).ok_or_else(|| Error::Invalid("name a part (Kick, Snare, Toms, Cymbals, Overheads, Room) or a mic to focus on".into()))?,
                };
                let now = s.track(id).and_then(|t| t.midi.as_ref()).map(|m| m.mix).ok_or_else(|| Error::Invalid("not a drum track".into()))?;
                let fresh = self.focus.as_ref().is_none_or(|f| f.track != id);
                if fresh {
                    self.kit_before.insert(id, now);
                }
                let level = db_to_gain(s.track(id).map_or(0.0, |t| t.gain_db));
                let old = self.focus.take();
                let (listen, matched, match_gain) = old.as_ref().map_or((focus::Listen::Now, true, 1.0), |f| (f.listen, f.matched, f.match_gain));
                let solo = solo.unwrap_or(old.as_ref().is_some_and(|f| f.solo && f.part == part_at));
                let lift = old.as_ref().filter(|f| f.track == id && f.part == part_at && f.solo == solo && (!solo || f.mic == mic_at)).map_or(1.0, |f| f.lift);
                if old.as_ref().is_none_or(|f| f.track != id || f.part != part_at || f.solo != solo || (solo && f.mic != mic_at)) {
                    self.kit_report = None;
                }
                let play = match old {
                    Some(f) if f.track == id && f.part == part_at => f.play,
                    other => {
                        self.focus = other;
                        self.end_focus();
                        let m = instrument::mix_of(&now);
                        focus::Play::new(clip, part_at, &m, &m, level)
                    }
                };
                play.listen(listen);
                self.focus = Some(Focus { track: id, part: part_at, mic: mic_at, solo, listen, matched, match_gain, lift, play });
                self.kit_untouched = false;
                self.kit_without = None;
                let name = aquafire_studio_model::KIT_PARTS[part_at];
                format!("Focus: {name} loops alone{}{}", match (solo, mic_at) { (true, Some(_)) => ", only this mic", (true, None) => ", only its own mics", _ => "" }, if fresh { " (before = the mix as it is now)" } else { "" })
            }
            Command::KitListen { to, matched } => {
                let to = match to {
                    Some(t) => Some(focus::Listen::find(t).ok_or_else(|| Error::Invalid(format!("listen to before, now or difference (not {t})")))?),
                    None => None,
                };
                let f = self.focus.as_mut().ok_or_else(|| Error::Invalid("Focus is off: start it with kit_focus first".into()))?;
                if let Some(t) = to {
                    f.listen = t;
                    f.play.listen(t);
                }
                if let Some(m) = matched {
                    f.matched = *m;
                    f.play.set_match(if *m { f.match_gain } else { 1.0 });
                }
                format!("Focus plays {}{}", match f.listen {
                    focus::Listen::Before => "the mix before",
                    focus::Listen::Now => "the mix now",
                    focus::Listen::Difference => "only the difference",
                }, if f.matched && f.listen != focus::Listen::Difference { ", as loud as before" } else { "" })
            }
            Command::KitMark => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let ids: Vec<u32> = match &self.focus {
                    Some(f) => vec![f.track],
                    None => s.tracks.iter().filter(|t| t.is_drums()).map(|t| t.id).collect(),
                };
                if ids.is_empty() {
                    return Err(Error::Invalid("this song has no drum track".into()));
                }
                for id in ids {
                    if let Some(m) = s.track(id).and_then(|t| t.midi.as_ref()) {
                        self.kit_before.insert(id, m.mix);
                    }
                }
                "Marked: the kit mix as it is now is \"before\"".into()
            }
            Command::CompareKit { on, without, .. } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                match (on, without) {
                    (true, Some(key)) => {
                        let mut less = Vec::new();
                        for t in &s.tracks {
                            if let Some(k) = t.midi.as_ref().and_then(|m| m.mix.without(key, &self.kit_mics(t.id))) {
                                less.push((t.id, k));
                            }
                        }
                        if less.is_empty() {
                            return Err(Error::Invalid(format!("no kit has a change called {key} (the state's kit changes list them)")));
                        }
                        self.kit_untouched = false;
                        self.kit_without = Some((key.clone(), less));
                        format!("Hearing the kit without its change to {key}")
                    }
                    (true, None) => {
                        self.kit_untouched = true;
                        self.kit_without = None;
                        "Hearing the kit untouched (A/B)".into()
                    }
                    (false, _) => {
                        self.kit_untouched = false;
                        self.kit_without = None;
                        "Hearing your kit sound again".into()
                    }
                }
            }
            Command::KitSetup { track, setup } => {
                let id = self.drum_track(track)?;
                let k = aquafire_studio_model::KitSetup::find(setup).ok_or_else(|| Error::Invalid(format!("there is no kit setup {setup} (try {})", aquafire_studio_model::KitSetup::ALL.map(|k| k.id()).join(", "))))?;
                let mics = self.kit_mics(id);
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).ok_or_else(|| Error::Invalid("not a drum track".into()))?;
                    m.mix = k.mix(&mics, &m.mix);
                    Ok(())
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                format!("{}: {}. {}", self.track_name(id), k.name(), k.about())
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
            Command::InsertBars { at_bar, bars, copy_from } => {
                if !(*bars > 0.0 && *bars <= 64.0) {
                    return Err(Error::Invalid("bars is how many to insert: more than 0, at most 64".into()));
                }
                let at = self.pos_s(at_bar)?;
                let from = copy_from.as_ref().map(|p| self.pos_s(p)).transpose()?;
                let (len, total) = self.song.as_ref().map(|s| (s.bar_s() * bars, s.length_s)).ok_or(Error::NoSong)?;
                if at < 0.0 || at > total {
                    return Err(Error::Invalid("at_bar is outside the song".into()));
                }
                if let Some(f) = from
                    && (f < 0.0 || f + len > total + 0.001)
                {
                    return Err(Error::Invalid("the bars to copy run past the end of the song".into()));
                }
                let was = self.bar_of(at);
                let lead_in = self.song.as_ref().is_some_and(|s| at < s.bar1_offset_s - clip_edit::EPS);
                self.edit(|s| {
                    s.insert_time(at, len, from);
                    Ok(())
                })?;
                self.recompute_activity();
                match from {
                    Some(f) => format!("All tracks: {bars} bar(s) copied from bar {} put in at bar {was}; everything after moved later", self.bar_of(f + if f >= at { len } else { 0.0 })),
                    None if lead_in => format!("All tracks: {bars} empty bar(s) put in before bar 1; everything after moved later, and the bar numbers stay with the music"),
                    None => format!("All tracks: {bars} empty bar(s) put in at bar {was}; everything after moved later"),
                }
            }
            Command::CompareBars { from_bar, to_bar, track } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let first = from_bar.unwrap_or(1.0).floor().max(1.0) as i64;
                let last = to_bar.map_or(first + 15, |b| (b.ceil() as i64 - 1).max(first + 1)).min(first + 31).min(s.bar_count() as i64);
                if last <= first {
                    return Err(Error::Invalid("there are not two bars to compare there".into()));
                }
                let audio: Vec<u32> = s.tracks.iter().filter(|t| self.audio.contains_key(&t.id)).map(|t| t.id).collect();
                let ids: Vec<u32> = match track {
                    Some(n) => vec![Self::find_track(&s, n)?],
                    None => {
                        let pitched: Vec<u32> = audio.iter().copied().filter(|id| s.track(*id).is_some_and(|t| matches!(t.role, Role::Bass | Role::Guitar | Role::Keys | Role::Synth | Role::Strings | Role::Other))).collect();
                        if pitched.is_empty() { audio.clone() } else { pitched }
                    }
                };
                let sr = ids.iter().find_map(|id| self.audio.get(id)).map(|a| a.sample_rate).ok_or_else(|| Error::Invalid("no audio to compare on that track".into()))?;
                let (t0, bars) = (s.bar_to_s(first as f64), (last - first + 1) as usize);
                let mut mono = vec![0.0f32; (s.bar_s() * bars as f64 * sr as f64) as usize + 1];
                for id in &ids {
                    for (m, x) in mono.iter_mut().zip(self.played_mono(&s, *id, t0, s.bar_s() * bars as f64)) {
                        *m += x;
                    }
                }
                let like = an::repeats::likeness(&an::repeats::bar_pictures(&mono, sr, s.bar_s() * sr as f64, bars));
                let names = |ids: &[u32]| ids.iter().map(|id| self.track_name(*id)).collect::<Vec<_>>().join(", ");
                let mut out = format!("Bars {first}–{last} of {} (1.00 is the same music; under 0.5 is different music; what all these bars share is taken out first):\n", names(&ids));
                for i in 0..bars {
                    let mut m: Vec<(usize, f32)> = (0..bars).filter(|j| *j != i && like[i][*j] >= 0.6).map(|j| (j, like[i][j])).collect();
                    m.sort_by(|a, b| b.1.total_cmp(&a.1));
                    let best = (0..bars).filter(|j| *j != i).map(|j| like[i][j]).fold(-1.0f32, f32::max);
                    out += &match m.is_empty() {
                        true => format!("bar {}: like no other bar here (closest {best:.2})\n", first + i as i64),
                        false => format!("bar {}: like {}\n", first + i as i64, m.iter().take(6).map(|(j, v)| format!("{} ({v:.2})", first + *j as i64)).collect::<Vec<_>>().join(", ")),
                    };
                }
                out += &format!("How the song opens ({:.3} s before bar 1):\n", s.bar1_offset_s);
                for id in &audio {
                    let (a, b) = an::repeats::opening_db(&self.played_mono(&s, *id, 0.0, 2.0), sr);
                    out += &format!(
                        "{}: first 30 ms {a:.0} dB, first 2 s {b:.0} dB{}\n",
                        self.track_name(*id),
                        if b < -60.0 { ": silent" } else if a > b - 10.0 { ": at full level from the first sample (it starts on the beat, or the audio was cut in mid-sound)" } else { ": comes in after the start" }
                    );
                }
                out
            }
            Command::SlipAudio { at, ms } => {
                let t = self.pos_s(at)?;
                let total = self.song.as_ref().map(|s| s.length_s).ok_or(Error::NoSong)?;
                if !(ms.abs() >= 0.5 && ms.abs() <= 500.0) {
                    return Err(Error::Invalid("ms is how far to slip: 0.5 to 500, negative for earlier".into()));
                }
                if t <= 0.0 || t >= total - 1.0 {
                    return Err(Error::Invalid("at must be inside the song".into()));
                }
                let d = ms / 1000.0;
                self.edit(|s| {
                    s.slip(t, d);
                    Ok(())
                })?;
                self.recompute_activity();
                format!("All tracks: everything from {t:.3} s (bar {}) on now sounds {:.1} ms {}; bar lines and sections stayed", self.bar_of(t), ms.abs(), if *ms > 0.0 { "later" } else { "earlier" })
            }
            Command::RemoveTime { from, to } => {
                let (a, b) = self.pos_range(from, to)?;
                let total = self.song.as_ref().map(|s| s.length_s).ok_or(Error::NoSong)?;
                if a < -0.001 || b > total + 0.001 || b - a > total - 1.0 {
                    return Err(Error::Invalid("from and to must be inside the song and leave some of it".into()));
                }
                let (a, b) = (a.max(0.0), b.min(total));
                self.edit(|s| {
                    s.remove_time(a, b);
                    Ok(())
                })?;
                self.recompute_activity();
                format!("All tracks: {:.3} s taken out; everything after moved up", b - a)
            }
            Command::SetTempoSection { from, to, bpm } => {
                let (a, b) = self.pos_range(from, to)?;
                let (a, b) = self.edit(|s| {
                    s.set_tempo_section(a, b, *bpm).map_err(Error::Invalid)?;
                    Ok((a.max(0.0), b.min(s.length_s)))
                })?;
                format!("{a:.3}–{b:.3} s is at {bpm:.2} BPM: {:.1} beats, the first at {a:.3} s. The click and the ruler follow it there; bar numbers and sections stayed", (b - a) * bpm / 60.0)
            }
            Command::ClearTempoSection { from, to } => {
                let (a, b) = self.pos_range(from, to)?;
                let n = self.edit(|s| Ok(s.clear_tempo(a, b)))?;
                if n == 0 {
                    return Err(Error::Invalid("no tempo section there".into()));
                }
                format!("{a:.3}–{b:.3} s is back on the song's tempo")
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
                // A recorded piece goes with every attempt behind it: the takes of its
                // recording run that no other piece on the track still plays.
                let mut gone: Vec<(u32, u32)> = Vec::new();
                self.edit(|song| {
                    let t = song.track_mut(id).unwrap();
                    let clips = t.clips.get_or_insert_with(Vec::new);
                    let c = clips.remove(i);
                    let group = c.take.and_then(|k| t.takes.iter().find(|x| x.id == k)).map(|x| x.group);
                    if let Some(g) = group {
                        let used: Vec<u32> = clips.iter().filter_map(|c| c.take).collect();
                        gone = t.takes.iter().filter(|x| x.group == g && !used.contains(&x.id)).map(|x| (x.id, x.number)).collect();
                        t.takes.retain(|x| !gone.iter().any(|(id, _)| *id == x.id));
                    }
                    Ok(())
                })?;
                if self.audition.is_some_and(|a| a.track == id && gone.iter().any(|(k, _)| *k == a.take)) {
                    self.audition = None;
                    self.transport.set_playing(false);
                }
                let with = match gone.len() {
                    0 => String::new(),
                    1 => format!(", with take {}", gone[0].1),
                    n => format!(", with its {n} takes"),
                };
                format!("{}: clip deleted{with}", self.track_name(id))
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
                    Some("drums") | Some("drum") | Some("kit") | Some("midi drums") => Role::Drums,
                    Some("keys") | Some("keyboard") | Some("keyboards") | Some("organ") | Some("piano") => Role::Keys,
                    Some("synth") | Some("obxf") | Some("ob-xf") | Some("surge") | Some("odin") | Some("vitrum") | Some("glass") => Role::Synth,
                    Some(k) => return Err(Error::Invalid(format!("kind is guitar, bass, vocal, drums, keys (an organ) or synth, not {k}"))),
                };
                let synth = match kind.as_deref().map(|k| k.trim().to_lowercase()).as_deref() {
                    Some("surge") => aquafire_studio_model::KeysSynth::Surge,
                    Some("odin") => aquafire_studio_model::KeysSynth::Odin,
                    Some("vitrum") | Some("glass") => aquafire_studio_model::KeysSynth::Vitrum,
                    _ if role == Role::Synth => aquafire_studio_model::KeysSynth::Obxf,
                    _ => aquafire_studio_model::KeysSynth::Organ,
                };
                let instrument = match role {
                    Role::Drums => Some(aquafire_studio_model::Instrument::DrumGizmo { kit: Self::find_kit(None)?.file }),
                    Role::Keys | Role::Synth => Some(aquafire_studio_model::Instrument::Keys { synth, sound: Self::first_sound(synth), set: Default::default() }),
                    _ => None,
                };
                let midi = instrument.map(|instrument| Midi { instrument, notes: Vec::new(), mix: Default::default(), profile: None, feel: Default::default() });
                let id = s.tracks.iter().map(|t| t.id).max().map_or(0, |m| m + 1);
                let track = Track { id, name: name.to_string(), role, source: Source::Recorded, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(Vec::new()), takes: Vec::new(), group_id: None, midi, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: (role == Role::LeadVocal).then_some(2), harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() };
                self.edit(|song| {
                    song.tracks.push(track);
                    Ok(())
                })?;
                self.armed = Some(id);
                format!("Added {name} ({}), armed", match role {
                    Role::Bass => "bass",
                    Role::LeadVocal => "vocal, from input 2 with no amp",
                    Role::Drums => "drums, DrumGizmo",
                    Role::Keys | Role::Synth => synth.label(),
                    _ => "guitar",
                })
            }
            Command::DuplicateTrack { track, name, settings_only } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let from = Self::find_track(&s, track)?;
                let src = s.track(from).ok_or_else(|| Error::NoTrack(track.clone()))?.clone();
                let taken = |n: &str| s.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(n));
                let name = match name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                    Some(n) if taken(n) => return Err(Error::Invalid(format!("there is already a track called {n}"))),
                    Some(n) => n.to_string(),
                    None => (2u32..).map(|k| format!("{} {k}", src.name)).find(|n| !taken(n)).unwrap_or_default(),
                };
                let id = s.tracks.iter().map(|t| t.id).max().map_or(0, |m| m + 1);
                let mut copy = Track { id, name: name.clone(), solo: false, ..src.clone() };
                let mut take_audio = Vec::new();
                if *settings_only {
                    copy.source = Source::Recorded;
                    copy.file = PathBuf::new();
                    copy.clips = Some(Vec::new());
                    copy.takes = Vec::new();
                    copy.tab = None;
                    copy.mute = false;
                    if let Some(m) = &mut copy.midi {
                        m.notes = Vec::new();
                    }
                } else if !copy.takes.is_empty() {
                    // Each take's files are copied into the new track's own folder: a take keeps
                    // one rendered sound beside its file, and two tracks with two tones would
                    // fight over it.
                    let dir = self.song_dir.clone().ok_or(Error::NoSong)?;
                    let folder: String = name.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '-' } else { c }).collect();
                    let rel = PathBuf::from(aquafire_studio_model::AUDIO_DIR).join(folder.trim());
                    std::fs::create_dir_all(dir.join(&rel)).map_err(|e| Error::Invalid(format!("{}: {e}", dir.join(&rel).display())))?;
                    for k in &mut copy.takes {
                        let put = |f: &PathBuf| -> Result<PathBuf, Error> {
                            let base = f.file_name().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("take.wav"));
                            let (stem, ext) = (base.file_stem().and_then(|x| x.to_str()).unwrap_or("take").to_string(), base.extension().and_then(|x| x.to_str()).unwrap_or("wav").to_string());
                            let to = (1u32..).map(|n| rel.join(if n == 1 { format!("{stem}.{ext}") } else { format!("{stem} ({n}).{ext}") })).find(|p| !dir.join(p).exists()).unwrap_or_default();
                            std::fs::copy(dir.join(f), dir.join(&to)).map_err(|e| Error::Invalid(format!("copying {}: {e}", f.display())))?;
                            Ok(to)
                        };
                        k.file = put(&k.file)?;
                        if let Some(di) = &k.di {
                            k.di = Some(put(di)?);
                        }
                        match project::read_wav(&dir.join(&k.file)) {
                            Ok(a) => take_audio.push(((id, k.id), Arc::new(a))),
                            Err(e) => log::warn!("{name} take {}: {e}", k.number),
                        }
                    }
                }
                if !*settings_only && let Some(a) = self.audio.get(&from).cloned() {
                    self.audio.insert(id, a);
                }
                self.takes.extend(take_audio);
                self.edit(|song| {
                    let at = song.tracks.iter().position(|t| t.id == from).map_or(song.tracks.len(), |i| i + 1);
                    song.tracks.insert(at, copy);
                    Ok(())
                })?;
                if *settings_only { format!("Added {name} with {}'s settings", src.name) } else { format!("Duplicated {} as {name}", src.name) }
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
            Command::Tune { track, on, to, amount, key } => self.tune(track, *on, to.as_deref(), *amount, key.as_deref())?,
            Command::SetTuneNote { track, from, to, pitch } => self.set_tune_note(track, from.as_ref(), to.as_ref(), pitch.as_deref())?,
            Command::TuneNotes { track, from, to } => self.tune_notes(track, from.as_ref(), to.as_ref())?,
            Command::Harmonize { track, steps, semitones, key, name, parallel } => self.harmonize(track, *steps, *semitones, key.as_deref(), name.as_deref(), !*parallel)?,
            Command::SetHarmony { track, steps, semitones, key, from, to, silent, whole, voice } => self.set_harmony(track, *steps, *semitones, key.as_deref(), from.as_ref(), to.as_ref(), *silent, *whole, *voice)?,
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
                            song.groups.push(aquafire_studio_model::Group { id, name: gname.clone(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, folded: false, stack: None, was_shared: false });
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
                        // A track that brings the very stack the group has would run it twice.
                        if t.midi.is_none()
                            && let Some(gs) = song.group(gid).and_then(|g| g.stack.as_ref())
                            && gs.doubled(&Stack::of(&t)).is_err()
                        {
                            t.clear_own_effects();
                        }
                        t.group_id = Some(gid);
                        song.tracks.insert((at + k).min(song.tracks.len()), t);
                    }
                    Ok(format!("{names} → group {}", song.group(gid).unwrap().name))
                })? + &self.stack_notes(&ids)
            }
            Command::MoveTrack { track, before } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let id = Self::find_track(s, track)?;
                let to = before.as_ref().map(|b| Self::find_track(s, b)).transpose()?;
                let name = s.track(id).map(|t| t.name.clone()).unwrap_or_default();
                let mut probe = (**s).clone();
                if !probe.move_track(id, to) {
                    return Err(Error::Invalid(format!("{name} is already there")));
                }
                let i = probe.tracks.iter().position(|t| t.id == id).unwrap_or(0);
                let said = match probe.tracks.get(i + 1) {
                    Some(n) => format!("{name} moved before {}", n.name),
                    None => format!("{name} moved to the end"),
                };
                self.edit(|song| {
                    song.move_track(id, to);
                    Ok(())
                })?;
                said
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
                        said.push(format!("panned {}", aquafire_studio_model::pan_label(g.pan)));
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
            Command::GroupStack { group, on, from, keep_own } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let gid = Self::find_group(s, group)?;
                let gname = s.group(gid).map(|g| g.name.clone()).unwrap_or_default();
                let audio: Vec<u32> = s.members(gid).filter(|t| t.midi.is_none()).map(|t| t.id).collect();
                if !*on {
                    if s.group(gid).is_some_and(|g| g.stack.is_none()) {
                        return Err(Error::Invalid(format!("group {gname} has no stack")));
                    }
                    let both: Vec<String> = s.members(gid).filter(|t| t.midi.is_none() && t.has_own_effects()).map(|t| t.name.clone()).collect();
                    self.edit(|song| {
                        song.group_mut(gid).unwrap().stack = None;
                        Ok(())
                    })?;
                    self.reamp.touch(true);
                    let kept = if both.is_empty() { String::new() } else { format!(". {} had a stack of its own on top and keeps only that", both.join(", ")) };
                    format!("Group {gname} has no stack now: its tracks each have a copy{kept}")
                } else {
                let src = match from {
                    Some(n) => {
                        let id = Self::find_track(s, n)?;
                        if !audio.contains(&id) {
                            return Err(Error::Invalid(format!("{} is not an audio track in group {gname}", self.track_name(id))));
                        }
                        id
                    }
                    None => *audio.first().ok_or_else(|| Error::Invalid(format!("group {gname} has no audio track")))?,
                };
                let keep_own = *keep_own;
                self.edit(|song| {
                    let from = song.track(src).unwrap().clone();
                    let mut stack = Stack::of(&from);
                    // The tone the track plays through moves up with it.
                    // (from another track of the group when this one has none of its own).
                    stack.tone = song.tone_of(&from).cloned().or_else(|| song.members(gid).find_map(|t| song.tone_of(t).cloned()));
                    for t in song.tracks.iter_mut().filter(|t| audio.contains(&t.id)) {
                        if t.id == src || !keep_own {
                            t.clear_own_effects();
                        }
                    }
                    song.group_mut(gid).unwrap().stack = Some(stack);
                    Ok(())
                })?;
                self.reamp.touch(true);
                let what = self.song.as_ref().and_then(|s| s.group(gid)).and_then(|g| g.stack.as_ref()).map(|s| s.summary()).unwrap_or_default();
                format!("Group {gname} has the stack from {} ({what}): its audio tracks play through it and keep level, pan and send of their own", self.track_name(src)) + &self.stack_notes(&audio)
                }
            }
            Command::CopyStack { from, to } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let (stack, src) = Self::stack_at(s, Self::find_owner(s, from)?)?;
                let to = Self::find_owner(s, to)?;
                let said = self.put_stack(stack, to)?;
                format!("Stack of {src} copied to {said}")
            }
            Command::ClearStack { track } => {
                let id = Self::find_track(self.song.as_ref().ok_or(Error::NoSong)?, track)?;
                self.edit(|s| {
                    let t = s.track_mut(id).unwrap();
                    if !t.has_own_effects() {
                        return Err(Error::Invalid(format!("{} has no tape, EQ or compressor of its own", t.name)));
                    }
                    t.clear_own_effects();
                    Ok(())
                })?;
                let s = self.song.as_ref().unwrap();
                match s.track(id).and_then(|t| s.stack_of(t).map(|_| s.group_of(t).unwrap().name.clone())) {
                    Some(g) => format!("{} has no stack of its own now: it plays through group {g}'s", self.track_name(id)),
                    None => format!("{} has no tape, EQ or compressor now", self.track_name(id)),
                }
            }
            Command::SaveStack { from, name } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let (stack, src) = Self::stack_at(s, Self::find_owner(s, from)?)?;
                let name = name.trim().to_string();
                if name.is_empty() {
                    return Err(Error::Invalid("a stack needs a name".into()));
                }
                let what = stack.summary();
                aquafire_studio_model::StackPreset { name: name.clone(), stack }.save(&self.album_dir).map_err(|e| Error::Invalid(e.to_string()))?;
                format!("Stack “{name}” saved from {src} ({what})")
            }
            Command::LoadStack { name, to } => {
                let p = aquafire_studio_model::StackPreset::find(&self.album_dir, name).ok_or_else(|| {
                    let have: Vec<String> = aquafire_studio_model::StackPreset::list(&self.album_dir).into_iter().map(|p| p.name).collect();
                    Error::Invalid(format!("no stack called {name}{}", if have.is_empty() { ": none are saved yet".to_string() } else { format!(": there is {}", have.join(", ")) }))
                })?;
                let to = Self::find_owner(self.song.as_ref().ok_or(Error::NoSong)?, to)?;
                let said = self.put_stack(p.stack, to)?;
                format!("Stack “{}” put on {said}", p.name)
            }
            Command::DeleteStack { name } => {
                let p = aquafire_studio_model::StackPreset::find(&self.album_dir, name).ok_or_else(|| Error::Invalid(format!("no stack called {name}")))?;
                std::fs::remove_file(aquafire_studio_model::StackPreset::path_in(&self.album_dir, &p.name)).map_err(|e| Error::Invalid(e.to_string()))?;
                format!("Stack “{}” deleted", p.name)
            }
            Command::SetKit { track, kit } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let id = Self::find_track(s, track)?;
                if !s.track(id).is_some_and(|t| t.is_drums()) {
                    return Err(Error::Invalid(format!("{} is not a drum track", self.track_name(id))));
                }
                let k = Self::find_kit(Some(kit))?;
                self.edit(|song| {
                    if let Some(m) = song.track_mut(id).and_then(|t| t.midi.as_mut()) {
                        m.instrument = aquafire_studio_model::Instrument::DrumGizmo { kit: k.file.clone() };
                    }
                    Ok(())
                })?;
                format!("{} plays {}", self.track_name(id), k.name)
            }
            Command::SetKeys { track, synth, sound, set, reset } => {
                use aquafire_studio_plugins::keys;
                let id = self.keys_track(track)?;
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let Some(aquafire_studio_model::Instrument::Keys { synth: k0, sound: sound0, set: set0 }) = s.track(id).and_then(|t| t.midi.as_ref()).map(|m| m.instrument.clone()) else { return Err(Error::NoSong) };
                let (mut k, mut snd, mut vals) = (k0, sound0, set0);
                let mut said = Vec::new();
                if let Some(name) = synth {
                    let n = aquafire_studio_model::KeysSynth::find(name).ok_or_else(|| Error::Invalid(format!("synth is organ, obxf, surge, odin or vitrum, not {name}")))?;
                    if n != k {
                        k = n;
                        snd = Self::first_sound(k);
                        vals.clear();
                    }
                    said.push(k.label().to_string());
                }
                if let Some(name) = sound {
                    let f = keys::find_sound(k, name).ok_or_else(|| Error::Invalid(format!("{} has no sound like {name} (list them: keys_sounds)", k.label())))?;
                    snd = f.id.clone();
                    vals.clear();
                    said.push(format!("“{}”", f.name));
                }
                if *reset {
                    vals.clear();
                    said.push("controls back to the sound's own".into());
                }
                if let Some(set) = set {
                    let knobs = keys::knobs(k);
                    for (id, v) in set {
                        let kn = knobs.iter().find(|x| x.id.eq_ignore_ascii_case(id)).or_else(|| knobs.iter().find(|x| x.name.eq_ignore_ascii_case(id))).ok_or_else(|| Error::Invalid(format!("{} has no control called {id} (list them: keys_controls)", k.label())))?;
                        if !v.is_finite() {
                            return Err(Error::Invalid(format!("{id} needs a number")));
                        }
                        let v = kn.clamp(*v);
                        vals.insert(kn.id.clone(), v);
                        said.push(match kn.positions.get(v.round() as usize) {
                            Some(p) => format!("{} {p}", kn.name),
                            None => format!("{} {}", kn.name, (v * 100.0).round() / 100.0),
                        });
                    }
                }
                if said.is_empty() {
                    return Err(Error::Invalid("give synth, sound, set or reset".into()));
                }
                keys::values(k, &snd, &vals).map_err(Error::Invalid)?;
                self.edit(|song| {
                    if let Some(m) = song.track_mut(id).and_then(|t| t.midi.as_mut()) {
                        m.instrument = aquafire_studio_model::Instrument::Keys { synth: k, sound: snd.clone(), set: vals.clone() };
                    }
                    Ok(())
                })?;
                if said.len() > 4 {
                    said = vec![format!("{} controls", said.len())];
                }
                format!("{}: {}", self.track_name(id), said.join(", "))
            }
            Command::SaveKeysPreset { track, name } => {
                let id = self.keys_track(track)?;
                let name = name.trim().to_string();
                if name.is_empty() {
                    return Err(Error::Invalid("a keyboard preset needs a name".into()));
                }
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let m = s.track(id).and_then(|t| t.midi.as_ref()).ok_or(Error::NoSong)?;
                let aquafire_studio_model::Instrument::Keys { synth, sound, set } = m.instrument.clone() else { return Err(Error::NoSong) };
                if aquafire_studio_plugins::keys::knobs(synth).is_empty() {
                    return Err(Error::Invalid(format!("{}'s settings are in its own window and cannot be saved as a preset here; save a patch there instead", synth.label())));
                }
                aquafire_studio_model::KeysPreset { name: name.clone(), synth, sound, set }.save(&self.album_dir).map_err(|e| Error::Invalid(e.to_string()))?;
                if m.profile.as_deref() != Some(name.as_str()) {
                    self.edit(|song| {
                        if let Some(m) = song.track_mut(id).and_then(|t| t.midi.as_mut()) {
                            m.profile = Some(name.clone());
                        }
                        Ok(())
                    })?;
                }
                format!("Keyboard preset “{name}” saved")
            }
            Command::OpenKeysPreset { track, name } => {
                let id = self.keys_track(track)?;
                let p = aquafire_studio_model::KeysPreset::find(&self.album_dir, name).ok_or_else(|| {
                    let all: Vec<String> = aquafire_studio_model::KeysPreset::list(&self.album_dir).into_iter().map(|p| p.name).collect();
                    Error::Invalid(format!("no keyboard preset called {name} (saved: {})", if all.is_empty() { "none yet".into() } else { all.join(", ") }))
                })?;
                aquafire_studio_plugins::keys::values(p.synth, &p.sound, &p.set).map_err(Error::Invalid)?;
                self.edit(|song| {
                    if let Some(m) = song.track_mut(id).and_then(|t| t.midi.as_mut()) {
                        m.instrument = aquafire_studio_model::Instrument::Keys { synth: p.synth, sound: p.sound.clone(), set: p.set.clone() };
                        m.profile = Some(p.name.clone());
                    }
                    Ok(())
                })?;
                format!("{} plays keyboard preset “{}” ({})", self.track_name(id), p.name, p.synth.label())
            }
            Command::DeleteKeysPreset { name } => {
                let p = aquafire_studio_model::KeysPreset::find(&self.album_dir, name).ok_or_else(|| Error::Invalid(format!("no keyboard preset called {name}")))?;
                let path = aquafire_studio_model::KeysPreset::path_in(&self.album_dir, &p.name);
                std::fs::remove_file(&path).map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?;
                format!("Keyboard preset “{}” removed", p.name)
            }
            Command::SaveKitProfile { track, name } => {
                let id = self.drum_track(track)?;
                let name = name.trim().to_string();
                if name.is_empty() {
                    return Err(Error::Invalid("a kit profile needs a name".into()));
                }
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let m = s.track(id).and_then(|t| t.midi.as_ref()).ok_or(Error::NoSong)?;
                let kit = m.instrument.kit().ok_or(Error::NoSong)?;
                let p = aquafire_studio_model::KitProfile { name: name.clone(), kit: kit.clone(), mix: m.mix };
                p.save(&self.album_dir).map_err(|e| Error::Invalid(e.to_string()))?;
                if m.profile.as_deref() != Some(name.as_str()) {
                    self.edit(|song| {
                        if let Some(m) = song.track_mut(id).and_then(|t| t.midi.as_mut()) {
                            m.profile = Some(name.clone());
                        }
                        Ok(())
                    })?;
                }
                format!("Kit profile “{name}” saved")
            }
            Command::OpenKitProfile { track, name } => {
                let id = self.drum_track(track)?;
                let p = aquafire_studio_model::KitProfile::find(&self.album_dir, name).ok_or_else(|| {
                    let all: Vec<String> = aquafire_studio_model::KitProfile::list(&self.album_dir).into_iter().map(|p| p.name).collect();
                    Error::Invalid(format!("no kit profile called {name} (saved: {})", if all.is_empty() { "none yet".into() } else { all.join(", ") }))
                })?;
                if !p.kit.is_file() {
                    return Err(Error::Invalid(format!("kit profile {} plays {}, which is no longer there", p.name, p.kit.display())));
                }
                self.edit(|song| {
                    if let Some(m) = song.track_mut(id).and_then(|t| t.midi.as_mut()) {
                        m.instrument = aquafire_studio_model::Instrument::DrumGizmo { kit: p.kit.clone() };
                        m.mix = p.mix;
                        m.profile = Some(p.name.clone());
                    }
                    Ok(())
                })?;
                format!("{} plays kit profile “{}”", self.track_name(id), p.name)
            }
            Command::RenameKitProfile { from, to } => {
                let to = to.trim().to_string();
                if to.is_empty() {
                    return Err(Error::Invalid("a kit profile needs a name".into()));
                }
                let mut p = aquafire_studio_model::KitProfile::find(&self.album_dir, from).ok_or_else(|| Error::Invalid(format!("no kit profile called {from}")))?;
                if !p.name.eq_ignore_ascii_case(&to) && aquafire_studio_model::KitProfile::find(&self.album_dir, &to).is_some() {
                    return Err(Error::Invalid(format!("there is already a kit profile called {to}")));
                }
                let old_name = std::mem::replace(&mut p.name, to.clone());
                let old = aquafire_studio_model::KitProfile::path_in(&self.album_dir, &old_name);
                let new = p.save(&self.album_dir).map_err(|e| Error::Invalid(e.to_string()))?;
                if old != new {
                    let _ = std::fs::remove_file(old);
                }
                let users = self.song.as_ref().is_some_and(|s| s.tracks.iter().any(|t| t.midi.as_ref().is_some_and(|m| m.profile.as_deref() == Some(old_name.as_str()))));
                if users {
                    self.edit(|song| {
                        for t in &mut song.tracks {
                            if let Some(m) = t.midi.as_mut().filter(|m| m.profile.as_deref() == Some(old_name.as_str())) {
                                m.profile = Some(to.clone());
                            }
                        }
                        Ok(())
                    })?;
                }
                format!("Kit profile “{old_name}” renamed “{to}”")
            }
            Command::SetDrumShape { track, part, attack, sustain, ring_hz, ring_db, send, gate, squeeze } => {
                let id = self.drum_track(track)?;
                let i = aquafire_studio_model::KitMix::part_index(part).ok_or_else(|| Error::Invalid(format!("there is no drum called {part} (try {})", aquafire_studio_model::KIT_PARTS.join(", ").to_lowercase())))?;
                let fix = |v: &Option<f32>, lo: f32, hi: f32| v.filter(|x| x.is_finite()).map(|x| x.clamp(lo, hi));
                let p = self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).ok_or_else(|| Error::Invalid("not a drum track".into()))?;
                    let p = &mut m.mix.shape[i];
                    if let Some(v) = fix(attack, -12.0, 12.0) { p.attack = v; }
                    if let Some(v) = fix(sustain, -12.0, 12.0) { p.sustain = v; }
                    if let Some(v) = fix(ring_hz, 60.0, 12_000.0) { p.ring_hz = v; }
                    if let Some(v) = fix(ring_db, -24.0, 12.0) { p.ring_db = v; }
                    if let Some(v) = fix(send, -24.0, 12.0) { p.send = v; }
                    if let Some(v) = fix(gate, 0.0, 1.0) { p.gate = v; }
                    if let Some(v) = fix(squeeze, 0.0, 1.0) { p.squeeze = v; }
                    Ok(*p)
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                format!("{} {}: attack {:+.1}, sustain {:+.1}, ring {:.0} Hz {:+.1}, reverb send {:+.1} dB, gate {:.0}%, compression {:.0}%", self.track_name(id), aquafire_studio_model::KIT_PARTS[i], p.attack, p.sustain, p.ring_hz, p.ring_db, p.send, p.gate * 100.0, p.squeeze * 100.0)
            }
            Command::SetKitMic { track, mic, level, mute, solo, flip, pan, model, distance, position } => {
                let id = self.drum_track(track)?;
                let mics = self.kit_mics(id);
                let want = mic.trim().to_lowercase();
                let i = mics.iter().position(|n| n.to_lowercase() == want).ok_or_else(|| Error::Invalid(format!("the kit has no mic called {mic} (it has {})", mics.join(", "))))?;
                let model = match model.as_deref().map(str::trim) {
                    None => None,
                    Some("" | "kit" | "own" | "none" | "as recorded") => Some(None),
                    Some(x) => Some(Some(aquafire_studio_model::MicModel::find(x).ok_or_else(|| {
                        Error::Invalid(format!("there is no mic model {x} (try kit, {})", aquafire_studio_model::MicModel::ALL.map(|m| m.id()).join(", ")))
                    })?)),
                };
                let (level, mute, solo, flip) = (level.filter(|x| x.is_finite()).map(|x| x.clamp(-60.0, 12.0)), *mute, *solo, *flip);
                let m = self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).ok_or_else(|| Error::Invalid("not a drum track".into()))?;
                    let m = &mut m.mix.mics[i];
                    if let Some(v) = level { m.level = v; }
                    if let Some(v) = mute { m.mute = v; }
                    if let Some(v) = solo { m.solo = v; }
                    if let Some(v) = flip { m.flip = v; }
                    if let Some(v) = pan { m.pan = Some(*v).filter(|p| p.is_finite() && p.abs() <= 1.0); }
                    if let Some(v) = model { m.model = v; }
                    // Within a hair of the kit's own place is the kit's own place.
                    let place = |v: &Option<f32>| v.filter(|x| x.is_finite()).map(|x| if x.abs() < 0.02 { 0.0 } else { x.clamp(-1.0, 1.0) });
                    if let Some(v) = place(distance) { m.distance = v; }
                    if let Some(v) = place(position) { m.position = v; }
                    Ok(*m)
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                format!("{} mic {}: {:+.1} dB{}{}{}{}", self.track_name(id), mics[i], m.level, if m.mute { ", muted" } else { "" }, if m.solo { ", solo" } else { "" }, if m.flip { ", polarity flipped" } else { "" }, m.pan.map(|p| format!(", pan {p:+.2}")).unwrap_or_default()) + &m.model.map(|x| format!(", sounds like a {}", x.name())).unwrap_or_default() + &Some(m.place_text(aquafire_studio_model::MicKind::of(&mics[i]))).filter(|s| !s.is_empty()).map(|s| format!(", {s}")).unwrap_or_default()
            }
            Command::SetKitBus { track, drive, smash, room_m, width, room_size } => {
                let id = self.drum_track(track)?;
                let room_size = match room_size.as_deref() {
                    None => None,
                    Some(x) => Some(aquafire_studio_model::RoomSize::find(x).ok_or_else(|| Error::Invalid(format!("there is no room size {x} (try own, small, medium, large)")))?),
                };
                let fix = |v: &Option<f32>, lo: f32, hi: f32| v.filter(|x| x.is_finite()).map(|x| x.clamp(lo, hi));
                let b = self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).ok_or_else(|| Error::Invalid("not a drum track".into()))?;
                    let b = &mut m.mix.bus;
                    if let Some(v) = fix(drive, -12.0, 6.0) { b.drive = v; }
                    if let Some(v) = fix(smash, -24.0, 12.0) { b.smash = v; }
                    if let Some(v) = fix(room_m, 0.0, 12.0) { b.room_m = v; }
                    if let Some(v) = fix(width, 0.0, 1.0) { b.width = v; }
                    if let Some(v) = room_size { b.room_size = v; }
                    Ok(*b)
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                format!("{} kit: drive {:+.1} dB, smash {:+.1} dB, rooms {:.1} m back in {} room, overheads {:.0}% wide", self.track_name(id), b.drive, b.smash, b.room_m, match b.room_size { aquafire_studio_model::RoomSize::Own => "the kit's own".to_string(), r => format!("a {}", r.id()) }, b.width * 100.0)
            }
            Command::ResetKitMix { track, part: None, change: Some(key) } => {
                let id = self.drum_track(track)?;
                let mics = self.kit_mics(id);
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).ok_or_else(|| Error::Invalid("not a drum track".into()))?;
                    m.mix = m.mix.without(key, &mics).ok_or_else(|| Error::Invalid(format!("the kit has no change called {key} (the state's kit changes list them)")))?;
                    Ok(())
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                format!("{}: {key} is back as the kit has it", self.track_name(id))
            }
            Command::ResetKitMix { track, part, .. } => {
                let id = self.drum_track(track)?;
                let i = match part {
                    Some(p) => Some(aquafire_studio_model::KitMix::part_index(p).ok_or_else(|| Error::Invalid(format!("there is no drum called {p}")))?),
                    None => None,
                };
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).ok_or_else(|| Error::Invalid("not a drum track".into()))?;
                    match i {
                        Some(i) => {
                            m.mix.parts[i] = Default::default();
                            m.mix.shape[i] = Default::default();
                        }
                        None => m.mix = aquafire_studio_model::KitMix { reverb: m.mix.reverb, ..Default::default() },
                    }
                    Ok(())
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                match i {
                    Some(i) => format!("{} {}: back to the kit's own sound", self.track_name(id), aquafire_studio_model::KIT_PARTS[i]),
                    None => format!("{}: the kit's mix is back as the kit has it", self.track_name(id)),
                }
            }
            Command::SetDrumMix { track, part, level, low, mid, high } => {
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let id = Self::find_track(s, track)?;
                if !s.track(id).is_some_and(|t| t.is_drums()) {
                    return Err(Error::Invalid(format!("{} is not a drum track", self.track_name(id))));
                }
                let i = aquafire_studio_model::KitMix::part_index(part).ok_or_else(|| Error::Invalid(format!("there is no drum called {part} (try {})", aquafire_studio_model::KIT_PARTS.join(", ").to_lowercase())))?;
                let fix = |v: &Option<f32>| v.filter(|x| x.is_finite()).map(|x| x.clamp(-24.0, 24.0));
                let p = self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).ok_or_else(|| Error::Invalid("not a drum track".into()))?;
                    let p = &mut m.mix.parts[i];
                    if let Some(v) = fix(level) { p.level = v; }
                    if let Some(v) = fix(low) { p.low = v; }
                    if let Some(v) = fix(mid) { p.mid = v; }
                    if let Some(v) = fix(high) { p.high = v; }
                    Ok(*p)
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                format!("{} {}: level {:+.1}, low {:+.1}, mid {:+.1}, high {:+.1} dB", self.track_name(id), aquafire_studio_model::KIT_PARTS[i], p.level, p.low, p.mid, p.high)
            }
            Command::SetDrumReverb { track, kind, amount, decay_s, predelay_ms, tone } => {
                let kind = match kind {
                    Some(k) => Some(aquafire_studio_model::ReverbKind::parse(k).ok_or_else(|| Error::Invalid(format!("there is no reverb kind {k} (room, plate, hall, chamber or gated)")))?),
                    None => None,
                };
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let id = Self::find_track(s, track)?;
                if !s.track(id).is_some_and(|t| t.is_drums()) {
                    return Err(Error::Invalid(format!("{} is not a drum track", self.track_name(id))));
                }
                let fix = |v: &Option<f32>, lo: f32, hi: f32| v.filter(|x| x.is_finite()).map(|x| x.clamp(lo, hi));
                let r = self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).ok_or_else(|| Error::Invalid("not a drum track".into()))?;
                    let r = &mut m.mix.reverb;
                    if let Some(k) = kind.filter(|k| *k != r.kind) {
                        r.kind = k;
                        (r.decay_s, r.predelay_ms) = k.defaults();
                    }
                    if let Some(v) = fix(amount, 0.0, 1.0) { r.amount = v; }
                    if let Some(v) = fix(decay_s, if r.kind == aquafire_studio_model::ReverbKind::Gated { 0.05 } else { 0.2 }, 8.0) { r.decay_s = v; }
                    if let Some(v) = fix(predelay_ms, 0.0, 100.0) { r.predelay_ms = v; }
                    if let Some(v) = fix(tone, 0.0, 1.0) { r.tone = v; }
                    Ok(*r)
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                format!("{} reverb: {}, amount {:.0}%, decay {:.1} s, pre-delay {:.0} ms, tone {:.0}%", self.track_name(id), r.kind.label(), r.amount * 100.0, r.decay_s, r.predelay_ms, r.tone * 100.0)
            }
            Command::ImportMidi { track, path, at_bar, replace } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let id = Self::find_track(&s, track)?;
                if !s.track(id).is_some_and(|t| t.is_midi()) {
                    return Err(Error::Invalid(format!("{} has no notes: it is not a drum or keyboard track (add one with kind drums or keys)", self.track_name(id))));
                }
                let mut p = PathBuf::from(path.trim());
                if p.is_relative() && let Some(d) = &self.song_dir {
                    p = d.join(&p);
                }
                let file = midi::read_notes(&p).map_err(Error::Invalid)?;
                if file.is_empty() {
                    return Err(Error::Invalid(format!("{} has no notes", p.display())));
                }
                let bar = at_bar.unwrap_or(1.0);
                let t0 = s.bar_to_s(bar);
                let beat = s.beat_s();
                // A keyboard holds each note as long as the file does; a drum is only hit.
                let held = s.track(id).is_some_and(|t| t.is_keys());
                let notes: Vec<Note> = file.iter().map(|n| Note { t_s: t0 + n.beat * beat, key: n.key, vel: n.vel, len_s: if held { n.len * beat } else { 0.0 }, nudge_ms: 0.0 }).filter(|n| n.t_s >= 0.0 && n.t_s < s.length_s).collect();
                let (a, b) = (notes.first().map_or(t0, |n| n.t_s), notes.last().map_or(t0, |n| n.t_s));
                let span_end = t0 + (file.last().map_or(0.0, |n| n.beat).floor() + 1.0) * beat;
                let count = notes.len();
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    if replace.unwrap_or(true) {
                        m.notes.retain(|n| n.t_s < t0 || n.t_s >= span_end);
                    }
                    m.notes.extend(notes);
                    m.notes.sort_by(|x, y| x.t_s.total_cmp(&y.t_s));
                    Ok(())
                })?;
                let name = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                format!("{}: {count} notes from {name} (bars {}–{})", self.track_name(id), self.bar_of(a), self.bar_of(b))
            }
            Command::TranscribeDrums { from, track, ride, humanize, even, from_bar, to_bar } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let id = self.drum_track(track)?;
                let (mut hits, report) = self.hear_drums(&s, from, ride.clone())?;
                let p = drums::Params::new(s.bpm, s.bar1_offset_s, s.beats_per_bar);
                if humanize.unwrap_or(true) {
                    drums::humanize(&mut hits, &p);
                }
                if even.unwrap_or(true) {
                    drums::even(&mut hits, &p);
                }
                let a = from_bar.map_or(f64::NEG_INFINITY, |b| s.bar_to_s(b));
                let b = to_bar.map_or(f64::INFINITY, |b| s.bar_to_s(b));
                let notes: Vec<Note> = hits.iter().filter(|h| h.t >= a && h.t < b && h.t < s.length_s).map(|h| Note { t_s: h.t, key: h.key, vel: h.vel, len_s: 0.0, nudge_ms: 0.0 }).collect();
                if notes.is_empty() {
                    return Err(Error::Invalid(format!("no drum hits found in {from} there")));
                }
                let mut said = format!("{}: {} notes from {from}", self.track_name(id), notes.len());
                let names = [(drums::KICK, "kick"), (drums::SNARE, "snare"), (drums::FLOOR_TOM, "floor tom"), (drums::HAT_CLOSED, "closed hat"), (drums::HAT_OPEN, "open hat"), (drums::HAT_PEDAL, "pedal hat"), (drums::RIDE, "ride"), (drums::CRASH_L, "crash L"), (drums::CRASH_R, "crash R")];
                let counts: Vec<String> = names.iter().map(|&(k, n)| (notes.iter().filter(|x| x.key == k).count(), n)).filter(|c| c.0 > 0).map(|(c, n)| format!("{c} {n}")).collect();
                said += &format!(" ({}). ", counts.join(", "));
                said += &format!("Kicks sit {:+.1} ms and snares {:+.1} ms from the grid; {} kicks and {} snares are more than 30 ms off it (fills, flams, or a grid that does not fit). ", report.kick_offset_ms, report.snare_offset_ms, report.kick_off_grid, report.snare_off_grid);
                said += &match report.ride.is_empty() {
                    true => "Ride: nowhere (hats throughout). ".to_string(),
                    false => format!("Ride in bars {}{}. ", report.ride.iter().map(|r| format!("{}–{}", r.0, r.1)).collect::<Vec<_>>().join(", "), if ride.is_some() { "" } else { " (decided from how the cymbals ring)" }),
                };
                said += "How the cymbals ring per four bars (level dB / fall after 190 ms dB): ";
                said += &report.blocks.iter().filter(|b| b.level > -70.0).map(|b| format!("{}–{} {:.0}/{:.0}{}", b.first_bar, b.last_bar, b.level, b.ring, if b.ride { " ride" } else { "" })).collect::<Vec<_>>().join("; ");
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    m.notes.retain(|n| n.t_s < a || n.t_s >= b);
                    m.notes.extend(notes);
                    m.notes.sort_by(|x, y| x.t_s.total_cmp(&y.t_s));
                    Ok(())
                })?;
                said
            }
            Command::DrumChart { track, from_bar, to_bar, recording } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let id = self.drum_track(track)?;
                let first = from_bar.floor() as i64;
                let last = to_bar.map_or(first + 7, |b| (b.ceil() as i64 - 1).max(first)).min(first + 31);
                let written: Vec<(f64, u8)> = s.track(id).map(|t| t.notes()).unwrap_or_default().iter().map(|n| (n.t_s, n.key)).collect();
                let heard: Option<Vec<(f64, u8)>> = match recording {
                    Some(r) => Some(self.hear_drums(&s, r, None)?.0.iter().map(|h| (h.t, h.key)).collect()),
                    None => None,
                };
                let mut out = String::from("C crash, r ride, x closed hat, o open hat, + pedal hat, S snare, T tom, K kick; lower case: off the sixteenth. Columns are sixteenths: 1 e & a 2 e & a …\n");
                for bar in first..=last {
                    out += &format!("bar {bar}\n{}", chart_bar(&s, &written, bar, if heard.is_some() { "written " } else { "" }));
                    if let Some(h) = &heard {
                        out += &chart_bar(&s, h, bar, "heard   ");
                    }
                }
                out
            }
            Command::MatchKit { track, recording, from_bar, to_bar } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let id = self.drum_track(track)?;
                let src = Self::find_track(&s, recording)?;
                if !self.audio.contains_key(&src) {
                    return Err(Error::Invalid(format!("{} has no audio to measure against", self.track_name(src))));
                }
                let (tr, rec_tr) = (s.track(id).unwrap(), s.track(src).unwrap());
                let m = tr.midi.as_ref().unwrap();
                let kit = m.instrument.kit().ok_or(Error::NoSong)?;
                let sr = s.sample_rate;
                let notes = Arc::new(m.feel.place(&m.notes, s.bar1_offset_s, s.beat_s(), sr as f64));
                if notes.is_empty() {
                    return Err(Error::Invalid(format!("{} has no notes yet", tr.name)));
                }
                let length = (s.length_s * sr as f64) as u64;
                let (mut kl, mut kr) = instrument::mix_now(id, kit, sr, length, &notes, &instrument::mix_of(&m.mix)).map_err(Error::Invalid)?;
                let g = db_to_gain(tr.gain_db);
                kl.iter_mut().chain(kr.iter_mut()).for_each(|x| *x *= g);
                // The recording as its track plays it: its fader, both sides.
                let g = db_to_gain(rec_tr.gain_db);
                let played = self.played(&s, src);
                let side = |c: usize| -> Vec<f32> { played[c.min(played.len() - 1)].iter().map(|x| x * g).collect() };
                let (rl, rr) = (side(0), side(1));
                let times: Vec<(f64, u8)> = notes.iter().map(|(f, k, _)| (*f as f64 / sr as f64, *k)).collect();
                let first = times.iter().map(|x| x.0).fold(f64::INFINITY, f64::min);
                let last = times.iter().map(|x| x.0).fold(0.0, f64::max);
                let span = (from_bar.map_or(first - 0.1, |b| s.bar_to_s(b)).max(0.0), to_bar.map_or(last + 2.0, |b| s.bar_to_s(b)).min(s.length_s));
                let sections: Vec<(String, f64, f64)> = s.sections.iter().map(|x| (x.name.clone(), s.bar_to_s(x.start_bar), s.bar_to_s(x.end_bar))).collect();
                let r = an::kitmatch::compare(an::kitmatch::Stereo { l: &rl, r: &rr }, an::kitmatch::Stereo { l: &kl, r: &kr }, sr, &times, &sections, span);
                format!(
                    "{} (fader {:+.1} dB) against {} (fader {:+.1} dB), bars {} to {}. Every figure is the kit minus the recording unless it says otherwise: + means the kit has more.\n{}",
                    tr.name,
                    tr.gain_db,
                    rec_tr.name,
                    rec_tr.gain_db,
                    fmt_bar(s.s_to_bar(span.0)),
                    fmt_bar(s.s_to_bar(span.1)),
                    r.text()
                )
            }
            Command::MatchSound { track, recording, from_bar, to_bar } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let (id, src) = (Self::find_track(&s, track)?, Self::find_track(&s, recording)?);
                let (tr, rec_tr) = (s.track(id).unwrap(), s.track(src).unwrap());
                if tr.is_midi() || id == src || !self.audio.contains_key(&src) {
                    return Err(Error::Invalid(format!("{} against {}: two audio tracks with the same part are needed", tr.name, rec_tr.name)));
                }
                let played = self.played(&s, src);
                let n = played.iter().map(|c| c.len()).max().unwrap_or(0);
                let rec: Vec<f32> = (0..n).map(|i| played.iter().map(|c| c.get(i).copied().unwrap_or(0.0)).sum::<f32>() / played.len().max(1) as f32).collect();
                let span = (from_bar.map_or(0.0, |b| s.bar_to_s(b)).max(0.0), to_bar.map_or(s.length_s, |b| s.bar_to_s(b)).min(s.length_s));
                let none = || Error::Invalid(format!("{} and {} never sound together there", tr.name, rec_tr.name));
                let now = an::soundmatch::compare(&rec, &self.alone(&s, id, true)?, s.sample_rate, span).ok_or_else(none)?;
                let raw = an::soundmatch::compare(&rec, &self.alone(&s, id, false)?, s.sample_rate, span).ok_or_else(none)?;
                format!(
                    "{} as it sounds now (tuning, tape, EQ, compressor, de-esser; no echo, reverb or fader) against {} as recorded, bars {} to {}.\n{}\n\n{} untouched (as recorded, tuned if it is tuned), for what the take itself is:\n{}",
                    tr.name,
                    rec_tr.name,
                    fmt_bar(s.s_to_bar(span.0)),
                    fmt_bar(s.s_to_bar(span.1)),
                    now.text(&tr.name, &rec_tr.name),
                    tr.name,
                    raw.text(&tr.name, &rec_tr.name)
                )
            }
            Command::ClearNotes { track, from_bar, to_bar } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let id = Self::find_track(&s, track)?;
                if !s.track(id).is_some_and(|t| t.is_midi()) {
                    return Err(Error::Invalid(format!("{} is not a drum or keyboard track", self.track_name(id))));
                }
                let a = from_bar.map_or(f64::NEG_INFINITY, |b| s.bar_to_s(b));
                let b = to_bar.map_or(f64::INFINITY, |b| s.bar_to_s(b));
                let mut gone = 0;
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    let before = m.notes.len();
                    m.notes.retain(|n| n.t_s < a || n.t_s >= b);
                    gone = before - m.notes.len();
                    Ok(())
                })?;
                format!("{}: {gone} notes cleared", self.track_name(id))
            }
            Command::SetTab { track, key, tuning, capo, summary, chords, parts, from_bar, to_bar } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let id = Self::find_track(&s, track)?;
                let tr = s.track(id).unwrap();
                if tr.role != Role::Guitar || tr.is_midi() {
                    return Err(Error::Invalid(format!("{} is not a guitar track: tab is for guitar tracks", tr.name)));
                }
                let mut tab = tr.tab.clone().unwrap_or_default();
                if let Some(t) = tuning {
                    let notes: Option<Vec<u8>> = t.iter().map(|n| aquafire_studio_model::tab::parse_pitch(n)).collect();
                    tab.tuning = notes.filter(|n| (4..=8).contains(&n.len()) && n.windows(2).all(|w| w[0] < w[1])).ok_or_else(|| Error::Invalid("tuning is 4 to 8 open strings, lowest first, as note names: [\"E2\",\"A2\",\"D3\",\"G3\",\"B3\",\"E4\"]".into()))?;
                }
                if let Some(c) = capo {
                    tab.capo = (*c).min(12);
                }
                if let Some(k) = key {
                    tab.key = k.trim().to_string();
                }
                if let Some(t) = summary {
                    tab.summary = t.trim().to_string();
                }
                let end = s.bar_count() as f64 + 1.0;
                let in_song = |bar: f64| bar >= 1.0 - 1e-6 && bar < end;
                let (a, b) = (from_bar.unwrap_or(f64::NEG_INFINITY), to_bar.unwrap_or(f64::INFINITY));
                let ranged = from_bar.is_some() || to_bar.is_some();
                let in_range = |bar: f64| bar >= a - 1e-6 && bar < b - 1e-6;
                if let Some(cs) = chords {
                    if let Some(bad) = cs.iter().find(|c| !in_song(c.bar) || c.name.trim().is_empty() || (ranged && !in_range(c.bar))) {
                        return Err(Error::Invalid(format!("chord \"{}\" at bar {} is outside {}", bad.name, fmt_bar(bad.bar), if ranged { "from_bar..to_bar" } else { "the song" })));
                    }
                    tab.chords.retain(|c| ranged && !in_range(c.bar));
                    tab.chords.extend(cs.iter().map(|c| aquafire_studio_model::TabChord { bar: c.bar, name: c.name.trim().to_string() }));
                }
                if let Some(ps) = parts {
                    let strings = tab.tuning.len() as u8;
                    for p in ps {
                        if p.name.trim().is_empty() {
                            return Err(Error::Invalid("every part needs a name (\"Rhythm\", \"Lead\")".into()));
                        }
                        if let Some(bad) = p.notes.iter().find(|n| !in_song(n.bar) || n.string < 1 || n.string > strings || n.fret > 24 || (ranged && !in_range(n.bar))) {
                            return Err(Error::Invalid(format!("{}: the note at bar {} (string {}, fret {}) does not fit: strings are 1 (highest) to {strings}, frets 0 to 24, bars inside {}", p.name, fmt_bar(bad.bar), bad.string, bad.fret, if ranged { "from_bar..to_bar" } else { "the song" })));
                        }
                    }
                    if !ranged {
                        tab.parts.clear();
                    }
                    for p in ps {
                        let name = p.name.trim();
                        let at = match tab.parts.iter().position(|x| x.name.eq_ignore_ascii_case(name)) {
                            Some(i) => i,
                            None => {
                                tab.parts.push(aquafire_studio_model::TabPart { name: name.to_string(), notes: vec![] });
                                tab.parts.len() - 1
                            }
                        };
                        tab.parts[at].notes.retain(|n| !in_range(n.bar));
                        tab.parts[at].notes.extend(p.notes.iter().cloned());
                    }
                }
                tab.tidy();
                let label = format!("{}: tab written ({}{} chords, {} notes{})", tr.name, if tab.key.is_empty() { String::new() } else { format!("{}, ", tab.key) }, tab.chords.len(), tab.note_count(), if tab.parts.is_empty() { String::new() } else { format!(" in {}", tab.parts.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")) });
                self.edit(|song| {
                    song.track_mut(id).unwrap().tab = Some(tab);
                    Ok(())
                })?;
                label
            }
            Command::ClearTab { track } => {
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let id = Self::find_track(&s, track)?;
                if s.track(id).is_some_and(|t| t.tab.is_none()) {
                    return Err(Error::Invalid(format!("{} has no tab", self.track_name(id))));
                }
                self.edit(|song| {
                    song.track_mut(id).unwrap().tab = None;
                    Ok(())
                })?;
                format!("{}: tab removed", self.track_name(id))
            }
            Command::EditNotes { track, remove, add, .. } => {
                let id = self.note_track(track)?;
                let s = self.song.clone().ok_or(Error::NoSong)?;
                for n in add {
                    let t = s.bar_to_s(n.bar);
                    if !(t >= 0.0 && t < s.length_s) || n.key > 127 {
                        return Err(Error::Invalid(format!("bar {} is outside the song", fmt_bar(n.bar))));
                    }
                }
                // A note the kit has no drum on would be written and never heard.
                if let Some(kit) = self.kit_of(id)
                    && !kit.map.is_empty()
                    && let Some(n) = add.iter().find(|n| !kit.map.iter().any(|(k, _)| *k == n.key) && !kit.spares.iter().any(|(_, s)| s.contains(&n.key)))
                {
                    let mut has: Vec<String> = kit.map.iter().map(|(k, name)| format!("{k} {name}")).collect();
                    has.sort_by_key(|s| s.split(' ').next().and_then(|k| k.parse::<u8>().ok()).unwrap_or(0));
                    return Err(Error::Invalid(format!("this kit has no drum on note {}: it would be silent. Its notes: {}", n.key, has.join(", "))));
                }
                let (mut gone, mut put) = (0, 0);
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    for r in remove {
                        let t = s.bar_to_s(r.bar);
                        let hit = m.notes.iter().enumerate().filter(|(_, n)| n.key == r.key && (n.t_s - t).abs() < SAME_NOTE_S).min_by(|a, b| (a.1.t_s - t).abs().total_cmp(&(b.1.t_s - t).abs())).map(|(i, _)| i);
                        if let Some(i) = hit {
                            m.notes.remove(i);
                            gone += 1;
                        }
                    }
                    for a in add {
                        let t = s.bar_to_s(a.bar);
                        m.notes.retain(|n| !(n.key == a.key && (n.t_s - t).abs() < SAME_NOTE_S && (n.nudge_ms - a.nudge_ms).abs() < 0.05));
                        m.notes.push(Note { t_s: t, key: a.key, vel: a.vel.clamp(1, 127), len_s: a.stop_s.clamp(0.0, 30.0), nudge_ms: a.nudge_ms });
                        put += 1;
                    }
                    aquafire_studio_model::feel::tidy(&mut m.notes);
                    if gone + put == 0 { Err(Error::Invalid("no such hit".into())) } else { Ok(()) }
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                let at = add.first().map(|n| n.bar).or(remove.first().map(|n| n.bar)).unwrap_or(1.0);
                let hits = |n: usize| if n == 1 { "1 hit".to_string() } else { format!("{n} hits") };
                let what = match (gone, put) {
                    (0, p) => format!("{} added", hits(p)),
                    (g, 0) => format!("{} removed", hits(g)),
                    (g, p) if g == p => format!("{} moved", hits(p)),
                    (g, p) => format!("{} removed, {} added", hits(g), hits(p)),
                };
                format!("{}: {what} (bar {})", self.track_name(id), fmt_bar((at * 100.0).round() / 100.0))
            }
            Command::SetVelocity { track, notes, vel, by } => {
                let id = self.note_track(track)?;
                let s = self.song.clone().ok_or(Error::NoSong)?;
                if vel.is_none() && by.is_none() {
                    return Err(Error::Invalid("give vel or by".into()));
                }
                let mut n_set = 0;
                let mut last = 0;
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    for r in notes {
                        let t = s.bar_to_s(r.bar);
                        if let Some(n) = m.notes.iter_mut().filter(|n| n.key == r.key && (n.t_s - t).abs() < SAME_NOTE_S).min_by(|a, b| (a.t_s - t).abs().total_cmp(&(b.t_s - t).abs())) {
                            let v = vel.map_or(n.vel as i32, |v| v as i32) + by.unwrap_or(0);
                            n.vel = v.clamp(1, 127) as u8;
                            last = n.vel;
                            n_set += 1;
                        }
                    }
                    if n_set == 0 { Err(Error::Invalid("no such hit".into())) } else { Ok(()) }
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                if n_set == 1 { format!("{}: hit strength {last}", self.track_name(id)) } else { format!("{}: strength of {n_set} hits", self.track_name(id)) }
            }
            Command::Straighten { track, grid, from_bar, to_bar } => {
                let id = self.note_track(track)?;
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let g = aquafire_studio_model::Grid::parse(grid.as_deref().unwrap_or("auto")).ok_or_else(|| Error::Invalid("grid is auto, 1/8, 1/16 or 1/32".into()))?;
                let a = from_bar.map_or(f64::NEG_INFINITY, |b| s.bar_to_s(b));
                let b = to_bar.map_or(f64::INFINITY, |b| s.bar_to_s(b));
                let mut moved = 0;
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    moved = aquafire_studio_model::feel::straighten(&mut m.notes, g, s.bar1_offset_s, s.beat_s(), a, b);
                    aquafire_studio_model::feel::tidy(&mut m.notes);
                    Ok(())
                })?;
                format!("{}: {moved} notes straightened onto the grid (they sound the same; clear nudges to make them exact)", self.track_name(id))
            }
            Command::Quantize { track, grid, strength, lengths, from_bar, to_bar } => {
                let id = self.note_track(track)?;
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let name = grid.as_deref().unwrap_or("1/16");
                let step = aquafire_studio_model::feel::step_beats(name).ok_or_else(|| Error::Invalid("grid is 1/4, 1/8, 1/16, 1/32, 1/8T or 1/16T".into()))?;
                let a = from_bar.map_or(f64::NEG_INFINITY, |b| s.bar_to_s(b));
                let b = to_bar.map_or(f64::INFINITY, |b| s.bar_to_s(b));
                let mut n = 0;
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    n = aquafire_studio_model::feel::quantize(&mut m.notes, step, strength.unwrap_or(1.0) as f64, lengths.unwrap_or(false), s.bar1_offset_s, s.beat_s(), a, b);
                    if n == 0 { Err(Error::Invalid("those notes are already on the grid".into())) } else { Ok(()) }
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                format!("{}: {n} note{} quantized to {name}", self.track_name(id), if n == 1 { "" } else { "s" })
            }
            Command::SetNoteLength { track, notes, beats } => {
                let id = self.keys_track(track)?;
                let s = self.song.clone().ok_or(Error::NoSong)?;
                if !(*beats > 0.0 && *beats <= 64.0) {
                    return Err(Error::Invalid("beats is how long the key is held: more than 0, up to 64".into()));
                }
                let mut n_set = 0;
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    for r in notes {
                        let t = s.bar_to_s(r.bar);
                        if let Some(n) = m.notes.iter_mut().filter(|n| n.key == r.key && (n.t_s - t).abs() < SAME_NOTE_S).min_by(|a, b| (a.t_s - t).abs().total_cmp(&(b.t_s - t).abs())) {
                            n.len_s = beats * s.beat_s();
                            n_set += 1;
                        }
                    }
                    if n_set == 0 { Err(Error::Invalid("no such note".into())) } else { Ok(()) }
                })?;
                format!("{}: {n_set} note{} held for {beats:.2} beat{}", self.track_name(id), if n_set == 1 { "" } else { "s" }, if *beats == 1.0 { "" } else { "s" })
            }
            Command::ClearNudges { track, from_bar, to_bar } => {
                let id = self.note_track(track)?;
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let a = from_bar.map_or(f64::NEG_INFINITY, |b| s.bar_to_s(b));
                let b = to_bar.map_or(f64::INFINITY, |b| s.bar_to_s(b));
                let mut n = 0;
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    n = aquafire_studio_model::feel::clear_nudges(&mut m.notes, a, b);
                    Ok(())
                })?;
                format!("{}: {n} nudges cleared", self.track_name(id))
            }
            Command::SetFeel { track, preset, amount, swing, swing_on, wander_ms, loose_ms, dynamics, kick_ms, snare_ms, hats_ms, toms_ms, cymbals_ms, seed } => {
                let id = self.note_track(track)?;
                let base = match preset {
                    Some(p) => Some(aquafire_studio_model::Feel::preset(p).ok_or_else(|| Error::Invalid(format!("no feel called {p}: machine, tight, live, laid_back, shuffle")))?),
                    None => None,
                };
                let mut out = aquafire_studio_model::Feel::default();
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    let mut f = base.map_or(m.feel, |b| aquafire_studio_model::Feel { seed: m.feel.seed, ..b });
                    if let Some(v) = amount {
                        f.amount = v.clamp(0.0, 1.0);
                    }
                    if let Some(v) = swing {
                        f.swing = v.clamp(0.0, 1.0);
                    }
                    if let Some(v) = swing_on {
                        f.swing_on = *v;
                    }
                    if let Some(v) = wander_ms {
                        f.wander_ms = v.clamp(0.0, 20.0);
                    }
                    if let Some(v) = loose_ms {
                        f.loose_ms = v.clamp(0.0, 20.0);
                    }
                    if let Some(v) = dynamics {
                        f.dynamics = v.clamp(0.0, 1.0);
                    }
                    for (i, v) in [kick_ms, snare_ms, hats_ms, toms_ms, cymbals_ms].into_iter().enumerate() {
                        if let Some(v) = v {
                            f.lean_ms[i] = v.clamp(-30.0, 30.0);
                        }
                    }
                    if let Some(v) = seed {
                        f.seed = *v;
                    }
                    m.feel = f;
                    out = f;
                    Ok(())
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                match out.preset_name() {
                    Some("Machine") => format!("{} feel: Machine (as written)", self.track_name(id)),
                    Some(n) => format!("{} feel: {n}, {:.0}%", self.track_name(id), out.amount * 100.0),
                    None => format!("{} feel: your own, {:.0}%", self.track_name(id), out.amount * 100.0),
                }
            }
            Command::SavePattern { track, name, from_bar, bars } => {
                let id = self.note_track(track)?;
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                if name.trim().is_empty() || *bars == 0 {
                    return Err(Error::Invalid("a pattern needs a name and at least one bar".into()));
                }
                let notes = s.track(id).map(|t| t.notes()).unwrap_or_default();
                let p = aquafire_studio_model::Pattern::take(name, notes, s.bar_to_s(*from_bar), *bars, s.beats_per_bar, s.beat_s());
                if p.notes.is_empty() {
                    return Err(Error::Invalid(format!("no notes in bars {}–{}", fmt_bar(*from_bar), fmt_bar(from_bar + *bars as f64))));
                }
                p.save(&self.album_dir).map_err(|e| Error::Invalid(e.to_string()))?;
                format!("Pattern {} saved: {} bars, {} hits", p.name, p.bars, p.notes.len())
            }
            Command::StampPattern { track, name, at_bar, times, replace } => {
                let id = self.note_track(track)?;
                let s = self.song.clone().ok_or(Error::NoSong)?;
                let p = aquafire_studio_model::Pattern::find(&self.album_dir, name).ok_or_else(|| Error::Invalid(format!("no pattern called {name}")))?;
                let times = times.unwrap_or(1).max(1);
                let t0 = s.bar_to_s(*at_bar);
                let end = t0 + times as f64 * p.beats() * s.beat_s();
                let notes: Vec<Note> = p.stamp(t0, times, s.beat_s()).into_iter().filter(|n| n.t_s >= 0.0 && n.t_s < s.length_s).collect();
                if notes.is_empty() {
                    return Err(Error::Invalid(format!("bar {} is outside the song", fmt_bar(*at_bar))));
                }
                let count = notes.len();
                self.edit(|song| {
                    let m = song.track_mut(id).and_then(|t| t.midi.as_mut()).unwrap();
                    if replace.unwrap_or(true) {
                        m.notes.retain(|n| n.t_s < t0 - 1e-6 || n.t_s >= end - 1e-6);
                    }
                    m.notes.extend(notes);
                    aquafire_studio_model::feel::tidy(&mut m.notes);
                    Ok(())
                })?;
                self.drum_mix_at = Some(std::time::Instant::now());
                format!("{}: {} × {times} at bar {} ({count} hits)", self.track_name(id), p.name, fmt_bar(*at_bar))
            }
            Command::DeletePattern { name } => {
                if !aquafire_studio_model::Pattern::delete(&self.album_dir, name) {
                    return Err(Error::Invalid(format!("no pattern called {name}")));
                }
                format!("Pattern {} deleted", name.trim())
            }
            Command::ExportMidi { track, path, from_bar, to_bar } => {
                let id = self.note_track(track)?;
                let s = self.song.as_ref().ok_or(Error::NoSong)?;
                let a = from_bar.map_or(s.bar_to_s(1.0).min(0.0), |b| s.bar_to_s(b));
                let b = to_bar.map_or(f64::INFINITY, |b| s.bar_to_s(b));
                let t0 = from_bar.map_or(s.bar_to_s(1.0), |b| s.bar_to_s(b));
                let notes: Vec<(f64, u8, u8)> = s.track(id).map(|t| t.notes()).unwrap_or_default().iter().filter(|n| n.t_s >= a && n.t_s < b && n.t_s >= t0 - 1e-6).map(|n| (((n.t_s - t0) / s.beat_s()).max(0.0), n.key, n.vel)).collect();
                if notes.is_empty() {
                    return Err(Error::Invalid("no notes to save".into()));
                }
                let mut p = PathBuf::from(path.trim());
                if p.is_relative() && let Some(d) = &self.song_dir {
                    p = d.join(&p);
                }
                if p.extension().is_none() {
                    p.set_extension("mid");
                }
                std::fs::write(&p, midi::write(&notes, 480)).map_err(|e| Error::Invalid(format!("{}: {e}", p.display())))?;
                format!("{} notes saved to {}", notes.len(), p.display())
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
                    // What is recorded is that track's sound.
                    if self.song.as_ref().and_then(|s| s.track(id)).is_some_and(Self::takes_a_tone) {
                        self.follow_tone(Some(id));
                    }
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
                if s.track(id).is_some_and(|t| t.is_midi()) {
                    if self.midi_in.is_none() {
                        return Err(Error::Invalid("no MIDI input: recording drums needs the audio running".into()));
                    }
                    if let Some(rx) = self.midi_in.as_mut() {
                        while rx.pop().is_ok() {}
                    }
                    self.midi_take.clear();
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
                    return Ok(format!("Recording {}: play the pads or a MIDI keyboard; Space stops", self.track_name(id)));
                }
                let rc = self.recorder.as_ref().ok_or_else(|| Error::Invalid("no audio input: recording needs the interface".into()))?;
                let t = s.track(id).ok_or_else(|| Error::NoTrack(id.to_string()))?;
                let group = t.takes.iter().map(|k| k.group).max().unwrap_or(0) + 1;
                let next_number = t.takes.iter().map(|k| k.number).max().unwrap_or(0) + 1;
                let folder: String = t.name.chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '-' } else { c }).collect();
                rc.start(record::Session { track: id, song_dir: dir, rel_dir: PathBuf::from(aquafire_studio_model::AUDIO_DIR).join(folder.trim()), next_number, group, sample_rate: s.sample_rate });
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
                    t.grades.retain(|g| g.take != k.id);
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
            Command::SetReference { track, to } => self.set_reference(track, to.as_deref())?,
            Command::GradeTrack { track, take } => self.grade_track(track, *take)?,
            Command::DismissMark { track, bar, kind, reason, restore } => self.dismiss_mark(track, *bar, kind.as_deref(), reason.as_deref(), *restore)?,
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
    /// What is heard in a drum recording (an audio track of the song), as notes.
    fn hear_drums(&self, s: &Song, from: &str, ride: Option<Vec<(i64, i64)>>) -> Result<(Vec<drums::Hit>, drums::Report), Error> {
        let src = Self::find_track(s, from)?;
        let audio = self.audio.get(&src).ok_or_else(|| Error::Invalid(format!("{} has no audio to listen to", self.track_name(src))))?;
        let mut p = drums::Params::new(s.bpm, s.bar1_offset_s, s.beats_per_bar);
        p.ride = ride;
        Ok(drums::transcribe(&self.played(s, src), audio.sample_rate, &p))
    }

    /// A track's audio as the song plays it, each channel on its own: where time was cut out
    /// or slipped, the notes heard in it must land where the song plays them, not where they
    /// are in the file. Fades and gains are left out.
    fn played(&self, s: &Song, id: u32) -> Vec<Vec<f32>> {
        let (Some(a), Some(t)) = (self.audio.get(&id), s.track(id)) else { return vec![] };
        if t.clips().is_empty() {
            return a.channels.clone();
        }
        let sr = a.sample_rate as f64;
        let n = (t.clips().iter().map(|c| c.end_s()).fold(0.0, f64::max) * sr) as usize;
        a.channels
            .iter()
            .map(|ch| {
                let mut out = vec![0.0f32; n];
                for c in t.clips().iter().filter(|c| !c.mute) {
                    let (dst, src) = ((c.start_s * sr).round() as usize, (c.src_s * sr).round() as usize);
                    let len = ((c.len_s * sr).round() as usize).min(n.saturating_sub(dst)).min(ch.len().saturating_sub(src));
                    out[dst..dst + len].copy_from_slice(&ch[src..src + len]);
                }
                out
            })
            .collect()
    }

    /// A track's audio as the song plays it (through its clips; fades and gains left out),
    /// mixed to mono, from `t0` for `len` seconds.
    fn played_mono(&self, s: &Song, id: u32, t0: f64, len: f64) -> Vec<f32> {
        let (Some(a), Some(t)) = (self.audio.get(&id), s.track(id)) else { return vec![] };
        let sr = a.sample_rate as f64;
        let mut out = vec![0.0f32; (len * sr) as usize];
        let whole = [Clip::whole(a.seconds())];
        let clips = if t.clips.is_some() { t.clips() } else { &whole };
        for c in clips.iter().filter(|c| !c.mute && c.start_s < t0 + len && c.end_s() > t0) {
            let (from, to) = (c.start_s.max(t0), c.end_s().min(t0 + len));
            let (dst, src, n) = (((from - t0) * sr) as usize, ((c.src_s + from - c.start_s) * sr) as usize, ((to - from) * sr) as usize);
            for i in 0..n.min(out.len().saturating_sub(dst)) {
                out[dst + i] = a.channels.iter().map(|ch| ch.get(src + i).copied().unwrap_or(0.0)).sum::<f32>() / a.channels.len().max(1) as f32;
            }
        }
        out
    }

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

    /// The albums and their songs, as they are on disk now.
    pub fn library(&self) -> project::albums::Library {
        project::albums::Library::load(&self.album_dir)
    }

    /// The open song's folder name: what the albums list it by.
    pub fn song_folder(&self) -> Option<String> {
        self.song_dir.as_ref().and_then(|d| d.file_name()).and_then(|n| n.to_str()).map(str::to_string)
    }

    /// Another song cannot be opened while a take is being recorded.
    fn may_leave_song(&self) -> Result<(), Error> {
        if self.recording().is_some() {
            return Err(Error::Invalid("recording: stop it before opening another song".into()));
        }
        Ok(())
    }

    /// Ends what belongs to the open song only (a comparison, a focus loop, a waiting Play).
    fn leave_song(&mut self) {
        self.play_waiting = false;
        self.kit_untouched = false;
        self.kit_without = None;
        self.end_focus();
        self.kit_before.clear();
        self.kit_shares = None;
    }

    fn open_dir(&mut self, dir: &Path) -> Result<String, Error> {
        self.may_leave_song()?;
        let song = Song::load(dir)?;
        self.leave_song();
        let name = song.name.clone();
        self.open_loaded(dir.to_path_buf(), song)?;
        self.follow_album()?;
        Ok(format!("Opened {name}"))
    }

    /// The open song's `album` (what a bounce is tagged with) follows the album it is on.
    fn follow_album(&mut self) -> Result<(), Error> {
        let Some(album) = self.song_folder().and_then(|f| self.library().album_of(&f).map(|a| a.name.clone())) else { return Ok(()) };
        if self.song.as_ref().is_some_and(|s| s.album != album) {
            self.edit(|s| {
                s.album = album;
                Ok(())
            })?;
            if let (Some(s), Some(dir), true) = (&self.song, &self.song_dir, self.autosave) {
                s.save(dir)?;
            }
        }
        Ok(())
    }

    fn open_loaded(&mut self, dir: PathBuf, song: Song) -> Result<(), Error> {
        let tracks = project::load_tracks(&dir, &song)?;
        self.takes = project::load_takes(&dir, &song).into_iter().collect();
        self.armed = None;
        self.audition = None;
        self.follow_tone(None);
        self.reamp.reset();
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
        self.tuned.clear();
        self.tune_lines.clear();
        let tuned: Vec<u32> = self.song.iter().flat_map(|s| s.tracks.iter().filter(|t| t.tune.is_some()).map(|t| t.id)).collect();
        for id in tuned {
            let _ = self.retune(id);
        }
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
                let audio = self.tune_source(t, src).and_then(|(k, ..)| self.tuned.get(&(t.id, src, k))).unwrap_or(audio);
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

    /// The song's MIDI tracks as the audio thread plays them, with mute, solo, level and pan
    /// applied. `live` attaches the loaded instruments (playback); without it, a bounce makes
    /// its own.
    fn midi_tracks(&self, s: &Song, live: bool) -> Vec<render::RenderMidi> {
        let sr = s.sample_rate as f64;
        let input = self.midi_input_track(s);
        s.tracks
            .iter()
            .enumerate()
            .filter_map(|(owner, t)| {
                let m = t.midi.as_ref()?;
                let keys = instrument::KeysSpec::of(&m.instrument).map(Arc::new);
                let kit = m.instrument.kit().cloned().unwrap_or_default();
                let group = s.group_of(t);
                let gain = if s.audible(t) { db_to_gain(t.gain_db + group.map_or(0.0, |g| g.gain_db)) } else { 0.0 };
                let mut pan = render::pan_gains(t.pan, false);
                if let Some(g) = group.filter(|g| g.pan != 0.0) {
                    let b = render::pan_gains(g.pan, false);
                    pan = [pan[0] * b[0], pan[1] * b[1]];
                }
                let notes = if keys.is_some() {
                    // A key with no length written is held for half a beat.
                    let held: Vec<Note> = m.notes.iter().map(|n| Note { len_s: if n.len_s > 0.0 { n.len_s } else { s.beat_s() * 0.5 }, ..*n }).collect();
                    Arc::new(m.feel.place(&held, s.bar1_offset_s, s.beat_s(), sr))
                } else {
                    Arc::new(m.feel.place(&m.notes, s.bar1_offset_s, s.beat_s(), sr))
                };
                let player = if live { self.players.get(&t.id).cloned() } else { None };
                Some(render::RenderMidi { owner, gain, pan, notes, kit, keys, player, input: input == Some(t.id), frozen: false, mix: instrument::mix_of(&m.mix), eq: t.eq.clone(), tape: t.tape.clone(), post: eq::Post::of(s, t), strip: None })
            })
            .collect()
    }

    /// The MIDI track a keyboard plays: the picked one if it is MIDI (while recording, the
    /// armed one, since that is where the notes go), else the armed one, else the first.
    fn midi_input_track(&self, s: &Song) -> Option<u32> {
        let midi = |id: &u32| s.track(*id).is_some_and(|t| t.is_midi());
        let (first, second) = if self.rec.is_some() { (self.armed, self.picked) } else { (self.picked, self.armed) };
        first.filter(midi).or_else(|| second.filter(midi)).or_else(|| s.tracks.iter().find(|t| t.is_midi()).map(|t| t.id))
    }

    /// Tells the engine which track is picked in the app, so the MIDI keyboard follows it.
    pub fn set_picked_track(&mut self, id: Option<u32>) {
        if self.picked == id {
            return;
        }
        let before = self.song.as_ref().and_then(|s| self.midi_input_track(s));
        self.picked = id;
        if self.song.as_ref().and_then(|s| self.midi_input_track(s)) != before {
            self.publish();
        }
    }

    /// Starts loading instruments for new MIDI tracks (or a changed kit) and lets go of those
    /// no longer needed.
    fn sync_players(&mut self) {
        let block = self.transport.block();
        let wanted: Vec<(u32, aquafire_studio_model::Instrument)> = self.song.as_ref().map(|s| s.tracks.iter().filter_map(|t| t.midi.as_ref().map(|m| (t.id, m.instrument.clone()))).collect()).unwrap_or_default();
        let same = |i: &aquafire_studio_model::Instrument, p: &instrument::Player| match instrument::KeysSpec::of(i) {
            Some(k) => p.keys.as_ref() == Some(&k.identity()),
            None => p.keys.is_none() && i.kit() == Some(&p.kit),
        };
        self.players.retain(|id, p| {
            let keep = wanted.iter().any(|(w, i)| w == id && same(i, p)) && (block == 0 || p.block == block);
            if !keep {
                p.retire();
            }
            keep
        });
        let sr = self.song.as_ref().map_or(48_000, |s| s.sample_rate);
        let block = if block == 0 { 64 } else { block };
        for (id, i) in wanted {
            let p = self.players.entry(id).or_insert_with(|| match (instrument::KeysSpec::of(&i), i.kit()) {
                (Some(k), _) => instrument::Player::load_keys(&k, sr, block),
                (None, kit) => instrument::Player::load(kit.map(PathBuf::as_path).unwrap_or(Path::new("")), sr, block),
            });
            if let Some(k) = instrument::KeysSpec::of(&i) {
                p.set_keys(&k);
            }
        }
    }

    /// A track's line alone as its clips play it, before any stack, level or pan.
    fn line_of(&self, s: &Song, id: u32) -> Result<Vec<f32>, Error> {
        self.alone(s, id, false)
    }

    /// A track on its own, mono, at no fader: untouched (tuned if it is tuned), or with
    /// `strip` through its tape, EQ, compressor and de-esser too (never its echo, spread
    /// or reverb send).
    fn alone(&self, s: &Song, id: u32, strip: bool) -> Result<Vec<f32>, Error> {
        let mut heard = s.clone();
        for t in &mut heard.tracks {
            t.mute = t.id != id;
            t.solo = false;
            if t.id == id {
                (t.gain_db, t.pan, t.group_id) = (0.0, 0.0, None);
                (t.eq, t.tape, t.strip) = Default::default();
            }
        }
        let sr = s.sample_rate;
        let length = (s.length_s * sr as f64) as u64;
        let state = RenderState { rides: Vec::new(), master: None, live_tones: Vec::new(), live_drums: Vec::new(), live_strips: Vec::new(), sample_rate: sr, length_frames: length, master_gain: 1.0, tracks: self.mix_tracks(&heard, None).into_iter().filter(|t| t.gain > 0.0).collect(), click: None, part: None, speed: 1.0, count_in: None, midi: Vec::new(), focus: None };
        if state.tracks.is_empty() {
            return Err(Error::Invalid(format!("{} has no audio to sing from", s.track(id).map_or("the track", |t| t.name.as_str()))));
        }
        let (l, r, _) = render::render_offline(&state, 0, length, false, &mut |_| {});
        let line: Vec<f32> = l.iter().zip(&r).map(|(a, b)| (a + b) * 0.5).collect();
        if !strip {
            return Ok(line);
        }
        let mut dry = s.clone();
        let Some(owner) = dry.tracks.iter().position(|t| t.id == id) else { return Ok(line) };
        let t = &mut dry.tracks[owner];
        (t.strip.echo, t.strip.send_db, t.strip.spread) = (None, None, 0.0);
        t.strip.rides.clear();
        match eq::Chain::of(&dry, owner) {
            Some(chain) => Ok(eq::run(&Audio { sample_rate: sr, channels: vec![line] }, &chain).channels.swap_remove(0)),
            None => Ok(line),
        }
    }

    /// The song's key as its pitched instruments (not `but`, drums or voices) say it.
    fn key_heard(&self, s: &Song, but: u32) -> Option<an::harmony::Key> {
        an::harmony::key_of_music(&self.music_of(s, but), s.sample_rate)
    }

    /// The song's pitched instruments (not `but`, drums or voices) together.
    fn music_of(&self, s: &Song, but: u32) -> Vec<f32> {
        let mut music: Vec<f32> = Vec::new();
        for t in s.tracks.iter().filter(|t| t.id != but && !t.is_midi() && t.harmony.is_none() && !matches!(t.role, Role::Drums | Role::Percussion | Role::LeadVocal | Role::BackingVocal)) {
            if let Some(a) = self.audio.get(&t.id) {
                if music.len() < a.frames() {
                    music.resize(a.frames(), 0.0);
                }
                for ch in &a.channels {
                    music.iter_mut().zip(ch).for_each(|(m, v)| *m += v);
                }
            }
        }
        music
    }

    /// What a tuned track plays from `src` (a take, or its own file): the key its corrected
    /// copy is kept under, where the audio's start sits in the song, and the audio.
    fn tune_source(&self, t: &Track, src: Option<u32>) -> Option<(u64, f64, &Arc<Audio>)> {
        use std::hash::{Hash, Hasher};
        let (base, at, audio) = self.tune_heard(t, src)?;
        let notes = &t.tune.as_ref()?.notes;
        if notes.is_empty() {
            return Some((base, at, audio));
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        base.hash(&mut h);
        for n in notes {
            (n.from_s.to_bits(), n.to_s.to_bits(), n.pitch.to_bits()).hash(&mut h);
        }
        Some((h.finish(), at, audio))
    }

    /// The same without the notes set by hand: the key of what the tuning itself decided.
    fn tune_heard(&self, t: &Track, src: Option<u32>) -> Option<(u64, f64, &Arc<Audio>)> {
        use std::hash::{Hash, Hasher};
        let tune = t.tune.as_ref()?;
        let audio = match src {
            None => self.audio.get(&t.id),
            Some(k) => self.takes.get(&(t.id, k)),
        }?;
        let at = t.clips().iter().find(|c| c.take == src).map(|c| c.start_s - c.src_s)?;
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (tune.to, tune.amount.to_bits(), &tune.key, at.to_bits(), Arc::as_ptr(audio) as usize, self.audio.get(&tune.to).map(|a| Arc::as_ptr(a) as usize)).hash(&mut h);
        Some((h.finish(), at, audio))
    }

    /// Makes the corrected copies a tuned track still lacks for what its clips play. Says
    /// what was done; `None` when the track is not tuned or nothing was missing.
    fn retune(&mut self, id: u32) -> Result<Option<String>, Error> {
        use an::harmony;
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let t = s.track(id).ok_or(Error::NoSong)?;
        let Some(tune) = &t.tune else { return Ok(None) };
        let mut sources: Vec<Option<u32>> = Vec::new();
        for c in t.clips() {
            if !sources.contains(&c.take) {
                sources.push(c.take);
            }
        }
        let todo: Vec<(Option<u32>, u64, f64, Arc<Audio>)> = sources.into_iter().filter_map(|src| self.tune_source(t, src).map(|(k, at, a)| (src, k, at, a.clone()))).filter(|(src, k, ..)| !self.tuned.contains_key(&(id, *src, *k))).collect();
        if todo.is_empty() {
            return Ok(None);
        }
        let to = s.track(tune.to).ok_or_else(|| Error::Invalid(format!("the track {} was tuned to is gone: tune it to another", t.name)))?;
        let key = match &tune.key {
            Some(k) => Some(harmony::Key::parse(k).ok_or_else(|| Error::Invalid(format!("{k:?} is not a key: say it like \"A minor\" or \"F# major\"")))?),
            None => None,
        };
        // The followed track as its clips play it, whether or not it is muted. Listened to
        // only when a source has not been heard yet.
        let mut guide: Option<Vec<f32>> = None;
        let (mut sung, mut followed, mut keyed, mut off) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for (src, k, at, audio) in todo {
            let base = self.tune_heard(t, src).map_or(k, |(b, ..)| b);
            let line = match self.tune_lines.get(&(id, src, base)) {
                Some(line) => line.clone(),
                None => {
                    if guide.is_none() {
                        let mut alone = (*s).clone();
                        alone.tracks.iter_mut().for_each(|o| o.tune = if o.id == tune.to { None } else { o.tune.take() });
                        let g = harmony::track_pitch(&self.line_of(&alone, tune.to)?, s.sample_rate);
                        if g.iter().filter(|v| **v > 0.0).count() < 20 {
                            return Err(Error::Invalid(format!("nothing in {} is sung on a pitch", to.name)));
                        }
                        guide = Some(g);
                    }
                    let guide = guide.as_ref().unwrap();
                    let f0 = harmony::track_pitch(&an::to_mono(&audio.channels), audio.sample_rate);
                    let first = (at / harmony::HOP_S).round() as i64;
                    let there: Vec<f32> = (0..f0.len() as i64).map(|i| usize::try_from(first + i).ok().and_then(|j| guide.get(j)).copied().unwrap_or(0.0)).collect();
                    let (auto, report) = harmony::tune_ratios(&f0, &there, key, tune.amount);
                    let line = Arc::new(TuneLine { at_s: at, f0, guide: there, auto, report });
                    self.tune_lines.retain(|(i, sr, _), _| !(*i == id && *sr == src));
                    self.tune_lines.insert((id, src, base), line.clone());
                    line
                }
            };
            let r = line.report;
            let n = line.f0.iter().filter(|v| **v > 0.0).count() as f32;
            sung += n;
            followed += n * r.followed;
            keyed += n * r.keyed;
            off += n * (r.followed + r.keyed) * r.off_cents;
            let ratios = line.ratios(&tune.notes);
            let channels = audio.channels.iter().map(|ch| harmony::retune(ch, audio.sample_rate, &line.f0, &ratios)).collect();
            // One corrected copy of each source: the one its notes are now.
            self.tuned.retain(|(i, sr, _), _| !(*i == id && *sr == src));
            self.tuned.insert((id, src, k), Arc::new(Audio { sample_rate: audio.sample_rate, channels }));
        }
        if sung == 0.0 {
            return Ok(Some("nothing sung on a pitch".into()));
        }
        let moved = followed + keyed;
        let mut said = format!("{:.0}% of the singing follows {}", 100.0 * followed / sung, to.name);
        if keyed > 0.0 {
            said.push_str(&format!(", {:.0}% went to the nearest of {}", 100.0 * keyed / sung, if key.is_some() { "the key's notes".to_string() } else { format!("{}'s notes", to.name) }));
        }
        if moved > 0.0 {
            said.push_str(&format!("; it was {:.0} cents off on average", off / moved));
        }
        Ok(Some(said))
    }

    /// [`Command::Tune`].
    fn tune(&mut self, track: &str, on: Option<bool>, to: Option<&str>, amount: Option<f32>, key: Option<&str>) -> Result<String, Error> {
        if self.rec.is_some() {
            return Err(Error::Invalid("stop recording first".into()));
        }
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let id = Self::find_track(&s, track)?;
        let t = s.track(id).unwrap();
        if t.is_midi() {
            return Err(Error::Invalid(format!("{} plays notes: pitch correction is for a sung track", t.name)));
        }
        if on == Some(false) {
            if t.tune.is_none() {
                return Ok(format!("{} is not tuned", t.name));
            }
            self.edit(|song| {
                song.track_mut(id).unwrap().tune = None;
                Ok(())
            })?;
            return Ok(format!("{} plays as it was sung", t.name));
        }
        let to = match (to, &t.tune) {
            (Some(name), _) => {
                let r = Self::find_track(&s, name)?;
                if r == id || s.track(r).is_some_and(|o| o.is_midi()) {
                    return Err(Error::Invalid("tune it to another track with the part sung in tune: the vocal stem".into()));
                }
                r
            }
            (None, Some(now)) => now.to,
            // The stem it replaces, else the only sung stem.
            (None, None) => match t.reference.filter(|r| s.track(*r).is_some()) {
                Some(r) => r,
                None => {
                    let stems: Vec<&Track> = s.tracks.iter().filter(|o| o.id != id && o.source == Source::Stem && o.harmony.is_none() && matches!(o.role, Role::LeadVocal | Role::BackingVocal) && self.audio.contains_key(&o.id)).collect();
                    let lead: Vec<&&Track> = stems.iter().filter(|o| o.role == Role::LeadVocal).collect();
                    match (&lead[..], &stems[..]) {
                        ([one], _) => one.id,
                        (_, [one]) => one.id,
                        _ => return Err(Error::Invalid("say which track has the part sung in tune: \"to\", the vocal stem".into())),
                    }
                }
            },
        };
        let amount = match amount {
            Some(a) if !(0.0..=100.0).contains(&a) => return Err(Error::Invalid("amount is 0 to 100".into())),
            Some(a) => a / 100.0,
            None => t.tune.as_ref().map_or(1.0, |n| n.amount),
        };
        let key = match key {
            Some("") => None,
            Some(k) => Some(an::harmony::Key::parse(k).ok_or_else(|| Error::Invalid(format!("{k:?} is not a key: say it like \"A minor\" or \"F# major\"")))?.name()),
            None => t.tune.as_ref().and_then(|n| n.key.clone()),
        };
        let tune = aquafire_studio_model::harmony::Tune { to, amount, key, notes: t.tune.as_ref().map(|n| n.notes.clone()).unwrap_or_default() };
        let what = tune.describe(&s.track(to).unwrap().name);
        let before = self.song.clone();
        self.edit(|song| {
            song.track_mut(id).unwrap().tune = Some(tune);
            Ok(())
        })?;
        match self.retune(id) {
            Ok(report) => Ok(format!("{} tuned {what}{}", t.name, report.map(|r| format!(": {r}")).unwrap_or_default())),
            Err(e) => {
                self.song = before;
                Err(e)
            }
        }
    }

    /// [`Command::SetTuneNote`].
    fn set_tune_note(&mut self, track: &str, from: Option<&Pos>, to: Option<&Pos>, pitch: Option<&str>) -> Result<String, Error> {
        use aquafire_studio_model::harmony::{parse_pitch, pitch_text};
        if self.rec.is_some() {
            return Err(Error::Invalid("stop recording first".into()));
        }
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let id = Self::find_track(&s, track)?;
        let t = s.track(id).unwrap();
        if t.tune.is_none() {
            return Err(Error::Invalid(format!("{} is not tuned: turn its tuning on first (tune)", t.name)));
        }
        let pitch = match pitch {
            Some(p) => Some(parse_pitch(p).ok_or_else(|| Error::Invalid(format!("{p:?} is not a pitch: say it like \"A3\", \"C#4 +20\" or a MIDI number")))?),
            None => None,
        };
        let (a, b) = match (from, to) {
            (Some(a), Some(b)) => (resolve_pos(&s, a).map_err(Error::Invalid)?, resolve_pos(&s, b).map_err(Error::Invalid)?),
            (None, None) if pitch.is_none() => (0.0, s.length_s),
            _ => return Err(Error::Invalid("say where the note is: from and to".into())),
        };
        if b <= a {
            return Err(Error::Invalid("the note's end has to be after its start".into()));
        }
        let before = self.song.clone();
        self.edit(|song| {
            song.track_mut(id).unwrap().tune.as_mut().unwrap().pin(a, b, pitch);
            Ok(())
        })?;
        if let Err(e) = self.retune(id) {
            self.song = before;
            return Err(e);
        }
        let span = format!("bars {:.2} to {:.2}", s.s_to_bar(a), s.s_to_bar(b));
        Ok(match pitch {
            Some(p) => format!("{} sings {} over {span}", t.name, pitch_text(p)),
            None if from.is_none() => format!("{} has no notes set by hand any more", t.name),
            None => format!("{} is tuned as before over {span}", t.name),
        })
    }

    /// [`Command::TuneNotes`].
    fn tune_notes(&self, track: &str, from: Option<&Pos>, to: Option<&Pos>) -> Result<String, Error> {
        use aquafire_studio_model::harmony::pitch_text;
        let s = self.song.as_ref().ok_or(Error::NoSong)?;
        let id = Self::find_track(s, track)?;
        let t = s.track(id).unwrap();
        let view = self.tune_view(id).ok_or_else(|| Error::Invalid(format!("{} is not tuned: turn its tuning on first (tune)", t.name)))?;
        let a = from.map(|p| resolve_pos(s, p).map_err(Error::Invalid)).transpose()?.unwrap_or(0.0);
        let b = to.map(|p| resolve_pos(s, p).map_err(Error::Invalid)).transpose()?.unwrap_or(f64::MAX);
        let notes: Vec<&TuneViewNote> = view.notes.iter().filter(|n| n.to_s > a && n.from_s < b).collect();
        if notes.is_empty() {
            return Ok(format!("{} sings no notes there", t.name));
        }
        let mut out = format!("{}: {} notes (bars from–to: sung → plays; what {} sings there)\n", t.name, notes.len(), s.track(t.tune.as_ref().unwrap().to).map_or("the followed track", |o| o.name.as_str()));
        for n in notes {
            out.push_str(&format!("{:.3}–{:.3}: {} → {}{}{}\n", s.s_to_bar(n.from_s), s.s_to_bar(n.to_s), pitch_text(n.sung), pitch_text(n.plays), n.guide.map(|g| format!("; {}", pitch_text(g.round()))).unwrap_or_default(), if n.by_hand { " (set by hand)" } else { "" }));
        }
        Ok(out)
    }

    /// A tuned track's pitch as the pitch editor shows it: what was sung, what plays and
    /// what the followed track sings, for each stretch its clips play, and its notes.
    /// `None` when the track is not tuned or its tuning has not been worked out.
    pub fn tune_view(&self, id: u32) -> Option<TuneView> {
        use an::harmony;
        let s = self.song.as_ref()?;
        let t = s.track(id)?;
        let tune = t.tune.as_ref()?;
        let midi = |hz: f32| if hz > 0.0 { 69.0 + 12.0 * (hz / 440.0).log2() } else { f32::NAN };
        let mut view = TuneView::default();
        let mut sources: Vec<Option<u32>> = Vec::new();
        for c in t.clips() {
            if !sources.contains(&c.take) {
                sources.push(c.take);
            }
        }
        for src in sources {
            let (base, ..) = self.tune_heard(t, src)?;
            let line = self.tune_lines.get(&(id, src, base))?;
            let ratios = line.ratios(&tune.notes);
            let sung: Vec<f32> = line.f0.iter().map(|hz| midi(*hz)).collect();
            let plays: Vec<f32> = sung.iter().zip(&ratios).map(|(m, r)| m + 12.0 * r.max(1e-3).log2()).collect();
            // The followed track in the octave the singing is in.
            let mut octave = 0.0f32;
            let guide: Vec<f32> = line
                .guide
                .iter()
                .zip(&plays)
                .map(|(hz, p)| {
                    let g = midi(*hz);
                    if !g.is_nan() && !p.is_nan() {
                        octave = 12.0 * ((p - g) / 12.0).round();
                    }
                    g + octave
                })
                .collect();
            let middle = |of: &[f32]| {
                let mut v: Vec<f32> = of.iter().copied().filter(|v| !v.is_nan()).collect();
                v.sort_by(f32::total_cmp);
                v.get(v.len() / 2).copied()
            };
            // The notes, cut too where a note set by hand starts or ends inside one.
            let frame = |t: f64| ((t - line.at_s) / harmony::HOP_S).round().max(0.0) as usize;
            let mut cuts: Vec<usize> = tune.notes.iter().flat_map(|p| [frame(p.from_s), frame(p.to_s)]).collect();
            cuts.sort_unstable();
            let mut notes: Vec<(usize, usize)> = Vec::new();
            for n in harmony::sung_notes(&line.f0, &ratios) {
                let mut from = n.from;
                for c in cuts.iter().filter(|c| **c >= n.from + 3 && **c + 3 <= n.to) {
                    if *c > from {
                        notes.push((from, *c));
                        from = *c;
                    }
                }
                notes.push((from, n.to));
            }
            let at = |i: usize| line.at_s + i as f64 * harmony::HOP_S;
            for c in t.clips().iter().filter(|c| c.take == src) {
                let (from_s, to_s) = (c.start_s, c.start_s + c.len_s);
                let (a, b) = ((((from_s - line.at_s) / harmony::HOP_S).ceil().max(0.0) as usize).min(sung.len()), (((to_s - line.at_s) / harmony::HOP_S).floor().max(0.0) as usize).min(sung.len()));
                if b <= a {
                    continue;
                }
                for (from, to) in notes.iter().filter(|n| n.0 < b && n.1 > a) {
                    let (i, j) = ((*from).max(a), (*to).min(b));
                    let (Some(was), Some(now)) = (middle(&sung[i..j]), middle(&plays[i..j])) else { continue };
                    let there = guide[i..j].iter().filter(|v| !v.is_nan()).count();
                    let (from_s, to_s) = (at(i), at(j));
                    let by_hand = tune.notes.iter().any(|p| p.from_s < to_s - 0.015 && p.to_s > from_s + 0.015);
                    view.notes.push(TuneViewNote { from_s, to_s, sung: was, plays: now, guide: middle(&guide[i..j]).filter(|_| there * 3 >= j - i), by_hand });
                }
                view.lines.push(TuneViewLine { from_s: at(a), sung: sung[a..b].to_vec(), plays: plays[a..b].to_vec(), guide: guide[a..b].to_vec() });
            }
        }
        view.notes.sort_by(|a, b| a.from_s.total_cmp(&b.from_s));
        Some(view)
    }

    /// The harmony `h` sung from its track as it is now, written to a new file in the song's
    /// audio folder named after `name`.
    fn sing(&self, s: &Song, h: &aquafire_studio_model::harmony::Harmony, name: &str) -> Result<(PathBuf, Arc<project::Audio>), Error> {
        use an::harmony::{self, Interval, Key};
        let dir = self.song_dir.clone().ok_or(Error::NoSong)?;
        let from = s.track(h.of).ok_or_else(|| Error::Invalid("the track this harmony sings is gone: make the harmony again from another".into()))?;
        let key = Key::parse(&h.key).ok_or_else(|| Error::Invalid(format!("{:?} is not a key: say it like \"A minor\" or \"F# major\"", h.key)))?;
        let sr = s.sample_rate;
        let line = self.line_of(s, h.of)?;
        let f0 = harmony::track_pitch(&line, sr);
        if f0.iter().filter(|v| **v > 0.0).count() < 20 {
            return Err(Error::Invalid(format!("nothing in {} is sung on a pitch", from.name)));
        }
        let base = match h.semitones {
            Some(st) => Interval::Semitones(st),
            None => Interval::Steps(h.steps, key),
        };
        let steps_at = |frame: usize| h.part_at((frame as f64 + 0.5) * harmony::HOP_S).and_then(|p| p.steps);
        let mut sung = if h.voice {
            let mut ratios = match h.semitones {
                Some(_) => harmony::ratios_each(&f0, |frame| steps_at(frame).map_or(base, |n| Interval::Steps(n, key))),
                None => harmony::voice_ratios(&f0, key, |frame| steps_at(frame).unwrap_or(h.steps), Some(&harmony::chroma(&self.music_of(s, h.of), sr))),
            };
            harmony::drift(&mut ratios);
            // A higher voice is a lighter one, a lower one darker.
            let up = h.semitones.map_or(h.steps > 0, |st| st > 0.0);
            harmony::late(&harmony::shift_voice(&line, sr, &f0, &ratios, if up { 1.06 } else { 0.95 }), sr)
        } else {
            let ratios = harmony::ratios_each(&f0, |frame| steps_at(frame).map_or(base, |n| Interval::Steps(n, key)));
            harmony::shift(&line, sr, &f0, &ratios)
        };
        // Where it does not sing: out and in again over a moment.
        let fade = (0.01 * sr as f64) as usize;
        for p in h.parts.iter().filter(|p| p.steps.is_none()) {
            let (a, b) = (((p.from_s * sr as f64) as usize).min(sung.len()), ((p.to_s * sr as f64) as usize).min(sung.len()));
            for (i, v) in sung[a..b].iter_mut().enumerate() {
                let edge = i.min(b - a - 1 - i);
                *v *= if edge < fade { 1.0 - (edge + 1) as f32 / fade as f32 } else { 0.0 };
            }
        }
        let audio = Arc::new(project::Audio { sample_rate: sr, channels: vec![sung] });
        let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' { c } else { '_' }).collect();
        let rel = (1..).map(|n: u32| PathBuf::from("audio").join(if n == 1 { format!("{safe}.wav") } else { format!("{safe} ({n}).wav") })).find(|p| !dir.join(p).exists()).unwrap_or_default();
        std::fs::create_dir_all(dir.join("audio")).map_err(|e| Error::Invalid(format!("{}: {e}", dir.display())))?;
        project::write_wav(&dir.join(&rel), &audio)?;
        Ok((rel, audio))
    }

    /// [`Command::Harmonize`].
    fn harmonize(&mut self, track: &str, steps: Option<i32>, semitones: Option<f32>, key: Option<&str>, name: Option<&str>, voice: bool) -> Result<String, Error> {
        use an::harmony::{self, Key};
        if self.rec.is_some() {
            return Err(Error::Invalid("stop recording first".into()));
        }
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let id = Self::find_track(&s, track)?;
        let from = s.track(id).unwrap().clone();
        if from.is_midi() {
            return Err(Error::Invalid(format!("{} plays notes, not a sung line: a harmony is made from audio", from.name)));
        }
        if steps.is_some() && semitones.is_some() {
            return Err(Error::Invalid("give steps (in the key) or semitones, not both".into()));
        }
        Self::harmony_range(steps, semitones)?;
        let (key, how) = match key {
            Some(k) => (Key::parse(k).ok_or_else(|| Error::Invalid(format!("{k:?} is not a key: say it like \"A minor\" or \"F# major\"")))?, ""),
            // The song's pitched instruments say the key; a line alone says less.
            None => match self.key_heard(&s, id).or_else(|| self.line_of(&s, id).ok().and_then(|l| harmony::estimate_key(&harmony::track_pitch(&l, s.sample_rate)))) {
                Some(k) => (k, if semitones.is_some() { "" } else { " (the key as heard from the song: give \"key\" if it is another)" }),
                // A fixed distance needs no key; one is kept for stretches set later.
                None if semitones.is_some() => (Key { tonic: 0, minor: false }, ""),
                None => return Err(Error::Invalid("the song's key could not be heard: give \"key\", like \"A minor\"".into())),
            },
        };
        let h = aquafire_studio_model::harmony::Harmony { of: id, steps: steps.unwrap_or(2), semitones, key: key.name(), parts: Vec::new(), voice };
        let taken = |n: &str| s.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(n));
        let name = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(n) if taken(n) => return Err(Error::Invalid(format!("there is already a track called {n}"))),
            Some(n) => n.to_string(),
            None => (1..).map(|n: u32| if n == 1 { format!("{} harmony", from.name) } else { format!("{} harmony {n}", from.name) }).find(|n| !taken(n)).unwrap_or_default(),
        };
        let (rel, audio) = self.sing(&s, &h, &name)?;
        let what = h.describe();
        let new_id = s.tracks.iter().map(|t| t.id).max().map_or(0, |m| m + 1);
        let mut strip = from.strip.clone();
        strip.rides.clear();
        let new = Track { id: new_id, name: name.clone(), role: Role::BackingVocal, source: Source::Stem, file: rel, gain_db: (from.gain_db - 6.0).max(-96.0), pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(audio.seconds())]), takes: Vec::new(), group_id: from.group_id, midi: None, tab: None, tone: None, eq: from.eq.clone(), tape: from.tape.clone(), strip, reference: None, line_in: None, harmony: Some(h), tune: None, grades: Vec::new(), dismissed: Vec::new() };
        self.audio.insert(new_id, audio);
        self.edit(|song| {
            let at = song.tracks.iter().position(|t| t.id == id).map_or(song.tracks.len(), |i| i + 1);
            song.tracks.insert(at, new);
            Ok(())
        })?;
        Ok(format!("{name}: {} sung {what}{how}", from.name))
    }

    fn harmony_range(steps: Option<i32>, semitones: Option<f32>) -> Result<(), Error> {
        if steps.is_some_and(|n| n == 0 || n.abs() > 14) || semitones.is_some_and(|n| !n.is_finite() || n == 0.0 || n.abs() > 12.0) {
            return Err(Error::Invalid("steps is 1 to 14 either way (2 = a third above, -2 = a third below); semitones up to 12 either way".into()));
        }
        Ok(())
    }

    /// [`Command::SetHarmony`]: changes what a harmony track sings and sings it again from
    /// its track as it is now. The track is put in again under a new id with the new file,
    /// so undo brings the old one back with its own audio.
    #[allow(clippy::too_many_arguments)]
    fn set_harmony(&mut self, track: &str, steps: Option<i32>, semitones: Option<f32>, key: Option<&str>, from: Option<&Pos>, to: Option<&Pos>, silent: bool, whole: bool, voice: Option<bool>) -> Result<String, Error> {
        if self.rec.is_some() {
            return Err(Error::Invalid("stop recording first".into()));
        }
        let s = self.song.clone().ok_or(Error::NoSong)?;
        let id = Self::find_track(&s, track)?;
        let old = s.track(id).unwrap().clone();
        let Some(mut h) = old.harmony.clone() else {
            return Err(Error::Invalid(format!("{} is not a harmony track: harmonize makes one", old.name)));
        };
        if steps.is_some() && semitones.is_some() {
            return Err(Error::Invalid("give steps (in the key) or semitones, not both".into()));
        }
        Self::harmony_range(steps, semitones)?;
        if let Some(k) = key {
            h.key = an::harmony::Key::parse(k).ok_or_else(|| Error::Invalid(format!("{k:?} is not a key: say it like \"A minor\" or \"F# major\"")))?.name();
        }
        if whole {
            h.parts.clear();
        }
        if let Some(v) = voice {
            h.voice = v;
        }
        let said = match (from, to) {
            (Some(a), Some(b)) => {
                let (a, b) = (resolve_pos(&s, a).map_err(Error::Invalid)?, resolve_pos(&s, b).map_err(Error::Invalid)?);
                if b <= a {
                    return Err(Error::Invalid("the stretch's end has to be after its start".into()));
                }
                let part = match (silent, steps) {
                    (true, _) => None,
                    (false, Some(n)) => Some(n),
                    (false, None) => return Err(Error::Invalid("say what the stretch sings: steps, or \"silent\":true".into())),
                };
                h.set_part(a, b, part);
                format!("{} from {} to {}", part.map_or("silent".to_string(), aquafire_studio_model::harmony::interval_name), format!("bar {}", fmt_bar(s.s_to_bar(a))), fmt_bar(s.s_to_bar(b)))
            }
            (None, None) => {
                if silent {
                    return Err(Error::Invalid("silent needs a stretch: from and to".into()));
                }
                if let Some(n) = steps {
                    (h.steps, h.semitones) = (n, None);
                } else if semitones.is_some() {
                    h.semitones = semitones;
                }
                h.describe()
            }
            _ => return Err(Error::Invalid("a stretch needs both from and to".into())),
        };
        let (rel, audio) = self.sing(&s, &h, &old.name)?;
        let new_id = s.tracks.iter().map(|t| t.id).max().map_or(0, |m| m + 1);
        let new = Track { id: new_id, file: rel, clips: Some(vec![Clip::whole(audio.seconds())]), harmony: Some(h), ..old.clone() };
        self.audio.insert(new_id, audio);
        self.edit(|song| {
            let at = song.tracks.iter().position(|t| t.id == id).ok_or(Error::NoSong)?;
            song.tracks[at] = new;
            for t in &mut song.tracks {
                if t.reference == Some(id) {
                    t.reference = Some(new_id);
                }
                if let Some(h) = &mut t.harmony {
                    if h.of == id {
                        h.of = new_id;
                    }
                }
                if let Some(n) = &mut t.tune {
                    if n.to == id {
                        n.to = new_id;
                    }
                }
            }
            if song.practice.part == Some(id) {
                song.practice.part = Some(new_id);
            }
            Ok(())
        })?;
        Ok(format!("{} sung again: {said}", old.name))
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
        let state = RenderState { rides: Vec::new(), master: None, live_tones: Vec::new(), live_drums: Vec::new(), live_strips: Vec::new(), sample_rate: s.sample_rate, length_frames: length, master_gain: 1.0, tracks: self.eq_now(&heard, self.mix_tracks(&heard, None).into_iter().filter(|t| t.gain > 0.0).collect()), click: None, part: None, speed: 1.0, count_in: None, midi: self.midi_tracks(&heard, false).into_iter().filter(|m| m.gain > 0.0).collect(), focus: None };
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
        let track = Track { id, name: name.to_string(), role, source: Source::Stem, file: rel.clone(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(audio.seconds())]), takes: Vec::new(), group_id: join, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() };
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
        let tracks = self.eq_now(s, self.mix_tracks(s, None));
        let midi = self.midi_tracks(s, false);
        // The master section shapes the whole mix only: single tracks and stems go out as they are.
        let whole = !(o.stems && only.is_none()) && only.is_none();
        let state = |tracks: Vec<RenderTrack>, midi: Vec<render::RenderMidi>| RenderState { rides: s.tracks.iter().map(|t| render::Rides::new(&t.strip, s.sample_rate)).collect(), master: whole.then(|| master::Bus::fresh(&s.master, s.sample_rate)), live_tones: Vec::new(), live_drums: Vec::new(), live_strips: Vec::new(), sample_rate: s.sample_rate, length_frames: length, master_gain: db_to_gain(s.master_db), tracks, click: None, part: None, speed: 1.0, count_in: None, midi, focus: None };
        let stems = o.stems && only.is_none();
        let parts = if stems {
            s.tracks
                .iter()
                .enumerate()
                .filter_map(|(owner, t)| {
                    let mine: Vec<RenderTrack> = tracks.iter().filter(|r| r.owner == owner && r.gain > 0.0 && !r.clips.is_empty()).cloned().collect();
                    let drums: Vec<render::RenderMidi> = midi.iter().filter(|m| m.owner == owner && m.gain > 0.0 && !m.notes.is_empty()).cloned().collect();
                    (!mine.is_empty() || !drums.is_empty()).then(|| (t.name.clone(), state(mine, drums)))
                })
                .collect::<Vec<_>>()
        } else {
            vec![(s.name.clone(), state(tracks, midi))]
        };
        if parts.is_empty() || parts.iter().all(|(_, p)| p.tracks.iter().all(|t| t.gain == 0.0) && p.midi.iter().all(|m| m.gain == 0.0 || m.notes.is_empty())) {
            return Err(Error::Invalid("nothing to bounce: every track is muted".into()));
        }
        let title = match only.and_then(|id| s.track(id)) {
            Some(t) => format!("{} - {}", s.name, t.name),
            None => s.name.clone(),
        };
        Ok(bounce::Job { title, album: s.album.clone(), sample_rate: s.sample_rate, start, end, range, stems, parts })
    }

    /// `tracks` with each one's audio through its track's EQ, made now (for a bounce).
    fn eq_now(&self, s: &Song, mut tracks: Vec<RenderTrack>) -> Vec<RenderTrack> {
        self.eq.lock().unwrap().apply(s, &mut tracks, true, false);
        tracks
    }

    /// Builds the audio thread's view of the song.
    fn publish(&mut self) {
        self.reamp.touch(false);
        self.sync_players();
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
        let live_tones = match (&self.song_dir, self.audition) {
            (Some(dir), None) => live_tone_tracks(&mut self.live_tones, &self.reamp, &self.album_dir, dir, &self.tone.rig, self.tone_track, s, &tracks),
            _ => Vec::new(),
        };
        let mut live_drums = Vec::new();
        let sr = s.sample_rate as f64;
        let mut grid = render::ClickParams::new(s.bar1_offset_s * sr, s.beat_s() * sr, s.beats_per_bar, db_to_gain(s.click.gain_db));
        for (slot, r) in grid.sections.iter_mut().zip(&s.tempo_sections) {
            *slot = (r.from_s * sr, r.to_s * sr, r.beat_s() * sr);
        }
        let p = &s.practice;
        let on = self.practicing;
        let part_gain = if self.comparing || p.part_db >= 0.0 { 1.0 } else if p.part_db <= aquafire_studio_model::PART_OFF_DB { 0.0 } else { db_to_gain(p.part_db) };
        let mut midi = if self.audition.is_some() { Vec::new() } else { self.midi_tracks(s, true) };
        // Drum parts rendered ahead play as audio; the rest (and every part until its render is
        // ready) play live.
        let length = (s.length_s * sr) as u64;
        let ids: Vec<u32> = s.tracks.iter().map(|t| t.id).collect();
        let mut keep = Vec::new();
        for m in &mut midi {
            let id = ids[m.owner];
            keep.push(id);
            if m.notes.is_empty() || m.keys.is_some() {
                // A keyboard always plays live: its controls are heard as they move.
                self.frozen.remove(&id);
                continue;
            }
            let less = self.kit_without.as_ref().and_then(|(_, v)| v.iter().find(|(i, _)| *i == id)).map(|(_, k)| *k);
            if self.kit_untouched || less.is_some() {
                // A/B: the live kit plays it with no changes (or without one), so switching is
                // instant.
                m.mix = instrument::mix_of(&less.unwrap_or_default());
                if let Some(p) = self.players.get(&id) {
                    p.set_mix(m.mix);
                }
                continue;
            }
            if let Some(p) = self.players.get(&id) {
                p.set_mix(m.mix);
            }
            let key = instrument::freeze_key(&m.kit, s.sample_rate, length, &m.notes, &m.mix);
            let raw_key = instrument::raw_key(&m.kit, s.sample_rate, length, &m.notes);
            // A knob that is moving is not rendered yet: the part is rendered once it rests.
            let moving = self.drum_mix_at.is_some();
            if self.frozen.get(&id).is_none_or(|f| f.key != key || (f.idle && !moving)) {
                // The same hits with the mix before stay to hand while this mix is made.
                let kept = self.frozen.remove(&id).and_then(|mut f| if f.raw_key == raw_key { f.audio.take().or_else(|| f.stale.take()) } else { None });
                let mut f = if moving { instrument::Frozen::idle(key, raw_key) } else { instrument::Frozen::start(id, key, m.kit.clone(), s.sample_rate, length, m.notes.clone(), m.mix, self.frozen_done.0.clone()) };
                f.stale = kept;
                self.frozen.insert(id, f);
            }
            let Some(f) = self.frozen.get(&id) else { continue };
            let track = |a: Arc<Audio>| RenderTrack { pan: m.pan, gain: m.gain, clips: vec![render::RenderClip::whole(a.frames() as u64)], owner: m.owner, audio: a };
            if let Some(a) = f.audio.clone() {
                m.frozen = true;
                tracks.push(track(a));
                // The raw mics in memory, so the next change to the mix is heard at once.
                instrument::warm_raw(id, &m.kit, s.sample_rate, length, &m.notes);
            } else if let Some(raw) = instrument::raw_ready(id, raw_key) {
                // Until the render is in, the audio thread mixes the raw mics itself: every
                // setting is heard as it changes.
                let run = match self.live_drums.get(&id) {
                    Some(r) if r.plays(&raw) => r.clone(),
                    _ => {
                        let r = live::LiveDrums::new(raw, s.sample_rate);
                        if let Some(old) = self.live_drums.insert(id, r.clone()) {
                            live::retire(old);
                        }
                        r
                    }
                };
                run.control.set_all(m.mix);
                let mut covers = 0u64;
                if let Some(a) = f.stale.clone().filter(|_| tracks.len() < 64) {
                    covers = 1 << tracks.len();
                    tracks.push(track(a));
                }
                live_drums.push(live::RenderDrums { owner: m.owner, gain: m.gain, pan: m.pan, covers, run });
                m.frozen = true;
            } else {
                // No raw mics in memory yet: the live kit plays the part meanwhile.
                instrument::warm_raw(id, &m.kit, s.sample_rate, length, &m.notes);
            }
        }
        if self.audition.is_none() {
            self.frozen.retain(|id, _| keep.contains(id));
            let gone: Vec<u32> = self.live_drums.keys().filter(|id| !keep.contains(id)).copied().collect();
            for id in gone {
                if let Some(old) = self.live_drums.remove(&id) {
                    live::retire(old);
                }
            }
        }
        // Each track's audio as it is before its stack: what a live strip plays.
        let dry: Vec<Arc<Audio>> = tracks.iter().map(|t| t.audio.clone()).collect();
        let behind = self.eq.lock().unwrap().apply(s, &mut tracks, false, self.audition.is_none());
        let mut live_tones = live_tones;
        // An instrument that plays live (a keyboard; a kit until its render is in) goes
        // through its track's stack as it plays.
        for m in midi.iter_mut().filter(|m| m.player.is_some() && !m.frozen) {
            let (Some(t), Some(chain)) = (s.tracks.get(m.owner), eq::Chain::of(s, m.owner)) else { continue };
            let l = self.live_strips.entry(t.id).or_insert_with(|| strip::StripLive::new(s.sample_rate));
            let params = Arc::new(strip::Params::of(&chain, s.sample_rate));
            l.follow(&params);
            l.poll();
            l.used = std::time::Instant::now();
            m.strip = Some(strip::Attached { params, run: l.run.clone(), epoch: l.epoch });
        }
        let live_strips = if self.audition.is_none() { live_strip_tracks(&mut self.live_strips, s, &tracks, &dry, &behind, &mut live_tones, &live_drums) } else { Vec::new() };
        let focus = self.focus.as_ref().map(|f| {
            if let Some((a, b)) = self.focus_mixes(f) {
                f.play.set(&a, &b);
            }
            f.play.set_level(db_to_gain(s.track(f.track).map_or(0.0, |t| t.gain_db)) * f.lift);
            f.play.clone()
        });
        self.render.store(Arc::new(RenderState {
            focus,
            // An audition plays its own tracks at their own levels.
            rides: if self.audition.is_none() { s.tracks.iter().map(|t| render::Rides::new(&t.strip, s.sample_rate)).collect() } else { Vec::new() },
            live_tones,
            live_drums,
            live_strips,
            midi,
            sample_rate: s.sample_rate,
            length_frames: (s.length_s * sr) as u64,
            master_gain: db_to_gain(s.master_db),
            master: Some(master::Bus::new(&s.master, s.sample_rate, self.master_run.clone())),
            tracks,
            click: s.click.enabled.then_some(grid),
            part: part.filter(|_| on).map(|i| (i, part_gain)),
            speed: if on { p.speed } else { 1.0 },
            count_in: ((on || self.record_mode) && self.audition.is_none() && (p.count_in_bars > 0 || p.loop_gap_beats > 0.0)).then(|| {
                let frames = p.count_in_bars as f64 * s.bar_s() * sr;
                let gap = p.loop_gap_beats * s.bar_s() / s.beats_per_bar as f64 * sr;
                let each = p.count_in_each_pass && frames > 0.0;
                // What is recorded ahead of a take, for coming in early: the gap, the last half
                // bar of a count-in that comes before every pass, or the last bar of one that
                // comes once.
                let lead = if gap > 0.0 { gap } else if each { 0.5 * s.bar_s() * sr } else { frames.min(s.bar_s() * sr) };
                render::CountIn { frames, wrap: if each { frames } else { gap }, lead, grid }
            }),
        }));
    }

    /// Per-beat loudness of a track as it plays (clips, fades and gains applied).
    fn level_map(&self, s: &Song, t: &aquafire_studio_model::Track) -> Option<LevelMap> {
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
        let kit_profiles = if s.tracks.iter().any(|t| t.midi.is_some()) { aquafire_studio_model::KitProfile::list(&self.album_dir).into_iter().map(|p| p.name).collect() } else { Vec::new() };
        Some(Summary {
            kit_profiles,
            song: s.name.clone(),
            bpm: s.bpm,
            bar1_offset_s: s.bar1_offset_s,
            bars: s.bar_count(),
            tracks: s.tracks.iter().map(|t| format!("{} ({:?}, {:+.1} dB{}{}{})", t.name, t.role, t.gain_db, if t.mute { ", muted" } else { "" }, if t.solo { ", solo" } else { "" }, s.group_of(t).map(|g| format!(", in group {}", g.name)).unwrap_or_default()) + &t.midi.as_ref().map(|m| format!(", MIDI drums playing {}{}, {} notes{}", m.instrument.label(), m.profile.as_ref().map(|p| format!(" (kit profile {p})")).unwrap_or_default(), m.notes.len(), drum_mix_text(&m.mix))).unwrap_or_default() + &if t.eq.bands.is_empty() { String::new() } else { format!(", EQ {}", t.eq.describe()) } + &if t.tape.on { format!(", tape {}", t.tape.describe()) } else { String::new() } + &if t.strip.comp.on { format!(", compressor {:.0} dB {:.1}:1", t.strip.comp.threshold_db, t.strip.comp.ratio) } else { String::new() } + &t.strip.send_db.map(|d| format!(", reverb send {d:+.1} dB{}", if t.strip.send_rides.is_empty() { String::new() } else { format!(" moving through the song ({} points, up to {:+.1} dB on top)", t.strip.send_rides.len(), t.strip.send_rides.iter().map(|r| r.db).fold(f32::MIN, f32::max)) })).unwrap_or_default() + &t.strip.gate.map(|g| format!(", gate {:.0} dB down under {:.0} dB", g.range_db, g.threshold_db)).unwrap_or_default() + &t.strip.deess.map(|d| format!(", de-esser {:.0} dB above {:.1} kHz", d.amount_db, d.freq_hz / 1000.0)).unwrap_or_default() + &t.tune.as_ref().map(|n| format!(", tuned {}", n.describe(s.track(n.to).map_or("a track that is gone", |o| o.name.as_str())))).unwrap_or_default() + &t.strip.echo.map(|e| format!(", echo {} {:+.1} dB{}", e.note(), e.level_db, if e.stereo { " stereo" } else { "" })).unwrap_or_default() + &if t.strip.spread > 0.0 { format!(", spread {:.0}%", t.strip.spread * 100.0) } else { String::new() } + &if t.strip.rides.is_empty() { String::new() } else { format!(", {}", t.strip.summary()) }).collect(),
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
                loop_gap_beats: s.practice.loop_gap_beats,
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

/// One bar of drum notes as rows of sixteenths (see `Command::DrumChart`).
fn chart_bar(s: &Song, notes: &[(f64, u8)], bar: i64, label: &str) -> String {
    let per = s.beats_per_bar as usize * 4;
    let six = s.beat_s() / 4.0;
    let t0 = s.bar_to_s(bar as f64);
    let rows: [(&str, &[u8], char); 8] = [("crash", &[49, 52, 55, 57], 'C'), ("ride ", &[51, 53, 59], 'r'), ("hat  ", &[42], 'x'), ("hat  ", &[46], 'o'), ("hat  ", &[44], '+'), ("snare", &[37, 38, 40], 'S'), ("tom  ", &[41, 43, 45, 47, 48, 50], 'T'), ("kick ", &[35, 36], 'K')];
    let mut lines: Vec<(&str, Vec<char>)> = Vec::new();
    for (name, keys, ch) in rows {
        let mut line = vec!['-'; per];
        let mut any = false;
        for &(t, k) in notes {
            let x = (t - t0) / six;
            let slot = x.round();
            if keys.contains(&k) && slot >= 0.0 && (slot as usize) < per {
                // Between two sixteenths (a flam, a thirty-second): lower case.
                line[slot as usize] = if (x - slot).abs() < 0.2 { ch } else { ch.to_ascii_lowercase() };
                any = true;
            }
        }
        if any {
            match lines.iter_mut().find(|l| l.0 == name) {
                Some(l) => l.1.iter_mut().zip(&line).for_each(|(a, b)| if *b != '-' { *a = *b }),
                None => lines.push((name, line)),
            }
        }
    }
    if lines.is_empty() {
        return format!("  {label}(nothing)\n");
    }
    lines.iter().map(|(n, l)| format!("  {label}{n} {}\n", l.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join(" "))).collect()
}

/// "33", "33.5", "33.25": bars without float noise.
pub fn fmt_bar(b: f64) -> String {
    let r = (b * 1000.0).round() / 1000.0;
    if r.fract() == 0.0 { format!("{r:.0}") } else { format!("{r}").trim_end_matches('0').to_string() }
}

/// Clip edges shorter than this get a tiny fade so a cut never clicks (2 ms at 48 kHz).
/// The drums whose level or EQ the musician changed, for the summary ("" when none).
fn drum_mix_text(m: &aquafire_studio_model::KitMix) -> String {
    let parts: Vec<String> = m
        .parts
        .iter()
        .zip(aquafire_studio_model::KIT_PARTS)
        .filter(|(p, _)| **p != aquafire_studio_model::PartMix::default())
        .map(|(p, n)| format!("{n} level {:+.1} low {:+.1} mid {:+.1} high {:+.1}", p.level, p.low, p.mid, p.high))
        .collect();
    let mut out = if parts.is_empty() { String::new() } else { format!(", drum mix (dB): {}", parts.join("; ")) };
    let shapes: Vec<String> = m
        .shape
        .iter()
        .zip(aquafire_studio_model::KIT_PARTS)
        .filter(|(p, _)| **p != aquafire_studio_model::DrumShape::default())
        .map(|(p, n)| format!("{n} attack {:+.1} sustain {:+.1} ring {:.0} Hz {:+.1} send {:+.1} gate {:.0}% compression {:.0}%", p.attack, p.sustain, p.ring_hz, p.ring_db, p.send, p.gate * 100.0, p.squeeze * 100.0))
        .collect();
    if !shapes.is_empty() {
        out += &format!(", drum shape (dB): {}", shapes.join("; "));
    }
    let mics: Vec<String> = m.mics.iter().enumerate().filter(|(_, x)| **x != aquafire_studio_model::MicMix::default()).map(|(i, x)| format!("#{} {:+.1}{}{}{}{}", i + 1, x.level, if x.mute { " muted" } else { "" }, if x.solo { " solo" } else { "" }, if x.flip { " flipped" } else { "" }, x.model.map(|m| format!(" as {}", m.name())).unwrap_or_default())).collect();
    if !mics.is_empty() {
        out += &format!(", kit mics (by channel number, dB): {}", mics.join("; "));
    }
    if m.bus != aquafire_studio_model::KitBus::default() {
        out += &format!(", kit bus drive {:+.1} smash {:+.1} rooms {:.1} m width {:.2}", m.bus.drive, m.bus.smash, m.bus.room_m, m.bus.width);
    }
    let r = &m.reverb;
    if r.amount > 0.0 {
        out += &format!(", drum reverb {} amount {:.2} decay {:.1} s pre-delay {:.0} ms tone {:.2}", r.kind.label(), r.amount, r.decay_s, r.predelay_ms, r.tone);
    }
    out
}

/// Seconds a drum's level or EQ must rest before its part renders ahead again.
const DRUM_MIX_SETTLE_S: f32 = 1.5;
/// How long a kit change rests before it is measured.
const KIT_MEASURE_SETTLE_S: f32 = 0.12;
const DECLICK_FRAMES: u64 = 96;

/// The audio thread's view of a track's clips: frames, muted clips left out, and a short
/// declick fade on every edge that is a real cut (not where a split left two clips touching,
/// and not at the very start or end of the file).
/// The recorded tracks that play through their tone live: those whose takes in memory were
/// made with another tone (a knob just moved), until they are made again. Also keeps a chain
/// ready for the track whose tone is in use, so its first change is heard at once.
#[allow(clippy::too_many_arguments)]
fn live_tone_tracks(live: &mut HashMap<u32, live::ToneLive>, reamp: &reamp::Reamp, album: &Path, song_dir: &Path, rig: &aquafire_studio_model::tone::Rig, in_use: Option<u32>, s: &Song, tracks: &[RenderTrack]) -> Vec<live::RenderTone> {
    let mut out = Vec::new();
    let mut keep = Vec::new();
    for (owner, t) in s.tracks.iter().enumerate() {
        let Some(tone) = s.tone_of(t) else { continue };
        if !Engine::takes_a_tone(t) || s.sample_rate != tone::DEVICE_RATE {
            continue;
        }
        // Every clip that plays must be a take with its clean guitar kept.
        let mut ids: Vec<u32> = Vec::new();
        let mut whole = true;
        for c in t.clips().iter().filter(|c| !c.mute) {
            match c.take.and_then(|k| t.take(k)).filter(|k| k.di.is_some()) {
                Some(k) if !ids.contains(&k.id) => ids.push(k.id),
                Some(_) => {}
                None => whole = false,
            }
        }
        if !whole || ids.is_empty() {
            continue;
        }
        ids.sort_unstable();
        let level = |k: &aquafire_studio_model::Take| k.level_db.unwrap_or(rig.monitor_db);
        let takes: Vec<&aquafire_studio_model::Take> = ids.iter().filter_map(|id| t.take(*id)).collect();
        let stale = takes.iter().any(|k| reamp.key_of((t.id, k.id), k).as_deref() != Some(tone::reamp_key(tone, s.bpm, level(k)).as_str()));
        if !stale && in_use != Some(t.id) {
            continue;
        }
        keep.push(t.id);
        let files: Vec<(u32, PathBuf)> = takes.iter().filter_map(|k| Some((k.id, song_dir.join(k.di.as_ref()?)))).collect();
        // A chain that could not be made is tried again when the tone changes.
        if !live.get(&t.id).is_some_and(|l| l.has(&files) && !(l.failed && l.made_for != *tone)) {
            live.insert(t.id, live::ToneLive::start(album, rig, tone, s.bpm, files));
        }
        let Some(l) = live.get_mut(&t.id) else { continue };
        l.poll();
        l.set(tone, s.bpm);
        if !stale || !l.ready() {
            continue;
        }
        let mut covers = 0u64;
        let mut gain = None;
        for (i, r) in tracks.iter().enumerate().filter(|(_, r)| r.owner == owner) {
            if i >= 64 {
                whole = false;
            } else {
                covers |= 1 << i;
                gain = Some(r.gain);
            }
        }
        let (true, Some(gain)) = (whole, gain) else { continue };
        let mut pan = render::pan_gains(t.pan, false);
        if let Some(g) = s.group_of(t).filter(|g| g.pan != 0.0) {
            let b = render::pan_gains(g.pan, false);
            pan = [pan[0] * b[0], pan[1] * b[1]];
        }
        let mut clips = Vec::new();
        for k in &takes {
            let Some(di) = l.di.get(&k.id) else { continue };
            let mine: Vec<Clip> = t.clips().iter().filter(|c| c.take == Some(k.id)).cloned().collect();
            for clip in render_clips(&mine, di.frames() as u64, s.sample_rate as f64) {
                clips.push(live::LiveClip { clip, di: di.clone(), level: db_to_gain(level(k)) });
            }
        }
        out.push(live::RenderTone { owner, gain, pan, covers, clips, run: l.run.clone(), strip: None });
    }
    live.retain(|id, _| keep.contains(id));
    out
}

/// The tracks that play through their stack live: those whose audio in memory was made with
/// other settings (a knob just moved) until it is made again, then for a moment more while
/// they fade back to it. A track playing through its tone live gets its stack after the tone.
fn live_strip_tracks(live: &mut HashMap<u32, strip::StripLive>, s: &Song, tracks: &[RenderTrack], dry: &[Arc<Audio>], behind: &[usize], tones: &mut [live::RenderTone], drums: &[live::RenderDrums]) -> Vec<strip::RenderStrip> {
    let mut out = Vec::new();
    let now = std::time::Instant::now();
    for (owner, t) in s.tracks.iter().enumerate() {
        let chain = eq::Chain::of(s, owner).filter(|_| !drums.iter().any(|d| d.owner == owner));
        let mine: Vec<usize> = tracks.iter().enumerate().filter(|(_, r)| r.owner == owner).map(|(i, _)| i).collect();
        let tone = tones.iter_mut().find(|x| x.owner == owner);
        let stale = !mine.is_empty() && mine.iter().all(|i| *i < 64) && mine.iter().any(|i| behind.contains(i));
        let was = live.get(&t.id).is_some_and(|l| l.live);
        // A stack with a tape machine keeps one made, so its first change is heard at once
        // (a machine takes a few seconds to start).
        let taped = chain.as_ref().is_some_and(|c| c.tape.active() || c.group.as_ref().is_some_and(|g| g.tape.active()));
        let Some(chain) = chain.filter(|_| tone.is_some() || stale || was || taped) else {
            if let Some(l) = live.get_mut(&t.id) {
                l.live = false;
                l.leaving = None;
            }
            continue;
        };
        let l = live.entry(t.id).or_insert_with(|| strip::StripLive::new(s.sample_rate));
        let params = Arc::new(strip::Params::of(&chain, s.sample_rate));
        l.follow(&params);
        l.poll();
        l.used = now;
        if tone.is_none() && !stale && !was {
            continue;
        }
        if !l.live {
            l.epoch = l.epoch.wrapping_add(1);
            l.live = true;
        }
        if let Some(tone) = tone {
            l.leaving = None;
            tone.strip = Some(strip::Attached { params, run: l.run.clone(), epoch: l.epoch });
            continue;
        }
        if stale {
            l.leaving = None;
        } else if l.leaving.get_or_insert(now).elapsed() >= strip::LEAVE || mine.is_empty() {
            l.live = false;
            l.leaving = None;
            continue;
        }
        let Some(first) = mine.first().map(|i| &tracks[*i]) else { continue };
        out.push(strip::RenderStrip {
            owner,
            gain: first.gain,
            pan: first.pan,
            covers: mine.iter().fold(0, |m, i| m | 1u64 << i),
            parts: mine.iter().map(|i| strip::Part { audio: dry[*i].clone(), clips: tracks[*i].clips.clone() }).collect(),
            mono: mine.iter().all(|i| dry[*i].channels.len() == 1),
            params,
            run: l.run.clone(),
            epoch: l.epoch,
            leaving: !stale,
        });
    }
    // A strip nothing has needed for a while goes, with its machines: never on the audio thread.
    let gone: Vec<u32> = live.iter().filter(|(id, l)| !l.live && (l.used.elapsed() >= strip::IDLE || s.track(**id).is_none())).map(|(id, _)| *id).collect();
    for id in gone {
        if let Some(l) = live.remove(&id) {
            live::retire(l);
        }
    }
    out
}

fn render_clips(clips: &[Clip], file_frames: u64, sr: f64) -> Vec<render::RenderClip> {
    let fr = |s: f64| (s * sr).round().max(0.0) as u64;
    let touches = |a: &Clip, b: &Clip| !a.mute && !b.mute && a.take == b.take && (a.end_s() - b.start_s).abs() < 1e-6 && (a.src_s + a.len_s - b.src_s).abs() < 1e-6 && (a.gain_db - b.gain_db).abs() < 1e-3;
    // Two clips that meet in song time but not in the file (time was taken out between them,
    // or put in): the first plays on under the second for the length of the fade, so the join
    // is a crossfade and not a dip to silence.
    let meets = |a: &Clip, b: &Clip| !a.mute && !b.mute && a.take == b.take && (a.end_s() - b.start_s).abs() < 1e-6 && !touches(a, b);
    let cross = |a: &Clip, b: &Clip| fr(a.fade_out_s.max(b.fade_in_s)).max(DECLICK_FRAMES).min(fr(b.len_s));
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
            let x_in = (i > 0 && meets(&clips[i - 1], c)).then(|| cross(&clips[i - 1], c));
            let x_out = clips.get(i + 1).filter(|n| meets(c, n)).map(|n| cross(c, n).min(file_frames.saturating_sub(src + len)));
            if x_in.is_some() || x_out.is_some_and(|x| x > 0) {
                let fade_in = x_in.unwrap_or_else(|| if src > 0 { fr(c.fade_in_s).max(DECLICK_FRAMES) } else { fr(c.fade_in_s) });
                let (len, fade_out) = match x_out {
                    Some(x) if x > 0 => (len + x, x),
                    _ => (len, if src + len < file_frames { fr(c.fade_out_s).max(DECLICK_FRAMES) } else { fr(c.fade_out_s) }),
                };
                return Some(render::RenderClip { start: fr(c.start_s), src, len, fade_in: fade_in.min(len), fade_out: fade_out.min(len), gain: db_to_gain(c.gain_db), cross_in: x_in.is_some(), cross_out: x_out.is_some_and(|x| x > 0) });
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
            Some(render::RenderClip { start: fr(c.start_s), src, len, fade_in: fade_in.min(len), fade_out: fade_out.min(len), gain: db_to_gain(c.gain_db), cross_in: false, cross_out: false })
        })
        .collect()
}

/// A short description of a track's clips for the assistant; `None` when it plays the whole file.
fn describe_clips(s: &Song, t: &aquafire_studio_model::Track, file_len: f64) -> Option<String> {
    // A drum track plays notes, not clips: it has none and is not silent.
    if t.midi.is_some() {
        return None;
    }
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
            lead_frames: 0,
            played_frame: None,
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
            master: Default::default(),
            practice: Default::default(),
            groups: Vec::new(),
            tempo_sections: Vec::new(),
            reverb: Default::default(),
        }
    }

    #[test]
    fn songs_are_opened_by_name_and_in_album_order() {
        let root = std::env::temp_dir().join(format!("aquafire-studio-albums-engine-{}", std::process::id())).join("Band");
        let _ = std::fs::remove_dir_all(&root);
        for name in ["One", "Two", "Three"] {
            let mut s = empty_song();
            s.name = name.into();
            s.album = "Old".into();
            std::fs::create_dir_all(root.join(name)).unwrap();
            s.save(&root.join(name)).unwrap();
        }
        let mut e = Engine::new(root.clone());
        let run = |e: &mut Engine, c: Command| e.execute(c, Who::You);
        // Songs found on disk are on the first album, named after the folder, by name.
        assert_eq!(e.library().albums[0].songs, ["One", "Three", "Two"]);
        assert_eq!(run(&mut e, Command::OpenSong { path: "three".into() }).unwrap(), "Opened Three");
        assert_eq!(e.song().unwrap().album, "Band", "the song is tagged with the album it is on");
        assert_eq!(run(&mut e, Command::NextSong).unwrap(), "Opened Two");
        assert!(run(&mut e, Command::NextSong).is_err(), "Two is the last song");
        assert_eq!(e.song_folder().as_deref(), Some("Two"));
        // Order and albums are kept in albums.json; nothing moves on disk.
        run(&mut e, Command::MoveSong { song: "Two".into(), album: None, position: Some(1) }).unwrap();
        assert_eq!(run(&mut e, Command::NextSong).unwrap(), "Opened One");
        run(&mut e, Command::NewAlbum { name: "Second".into() }).unwrap();
        run(&mut e, Command::MoveSong { song: "One".into(), album: Some("Second".into()), position: None }).unwrap();
        assert_eq!(e.song().unwrap().album, "Second");
        assert!(run(&mut e, Command::PreviousSong).is_err(), "One is alone on Second");
        assert!(root.join("One").join(aquafire_studio_model::SONG_FILE).is_file());
        let lib = Engine::new(root.clone()).library();
        assert_eq!(lib.albums.iter().map(|a| (a.name.as_str(), a.songs.len())).collect::<Vec<_>>(), [("Band", 2), ("Second", 1)]);
        assert_eq!(e.history().len(), 0, "arranging albums is not a song edit");
        // A song that is already there is never imported over.
        let err = run(&mut e, Command::ImportZip { path: "/nowhere/Two Stems (120BPM).zip".into(), album: None }).unwrap_err().to_string();
        assert!(err.contains("already in the library"), "{err}");
        let _ = std::fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn a_fader_drag_is_one_undo_step() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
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

    fn drum_engine(tag: &str) -> (Engine, PathBuf) {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-notes-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Engine::new(dir.clone());
        e.set_autosave(false);
        let mut song = empty_song();
        let midi = Midi { instrument: aquafire_studio_model::Instrument::DrumGizmo { kit: "/no/such/kit.xml".into() }, notes: vec![], mix: Default::default(), profile: None, feel: Default::default() };
        song.tracks = vec![Track { id: 0, name: "Kit".into(), role: Role::Drums, source: Source::Stem, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: None, takes: vec![], group_id: None, midi: Some(midi), tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() }];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(dir.clone());
        (e, dir)
    }

    fn hits(e: &Engine) -> Vec<(f64, u8, u8)> {
        let s = e.song().unwrap();
        s.tracks[0].notes().iter().map(|n| (s.s_to_bar(n.t_s), n.key, n.vel)).collect()
    }

    #[test]
    fn a_track_is_duplicated_whole_or_as_its_settings_only() {
        let (mut e, dir) = drum_engine("dup");
        e.execute(Command::AddTrack { name: "Gtr".into(), kind: None }, Who::You).unwrap();
        let x = vec![0.25f32; 4_800];
        std::fs::create_dir_all(dir.join("audio/Gtr")).unwrap();
        project::write_wav(&dir.join("audio/Gtr/take-1.wav"), &Audio { sample_rate: 48_000, channels: vec![x.clone()] }).unwrap();
        project::write_wav(&dir.join("audio/Gtr/take-1-di.wav"), &Audio { sample_rate: 48_000, channels: vec![x] }).unwrap();
        let take = Take { id: 1, number: 1, group: 1, file: "audio/Gtr/take-1.wav".into(), di: Some("audio/Gtr/take-1-di.wav".into()), start_s: 0.0, len_s: 0.1, lead_s: 0.0, tone: String::new(), tone_key: None, level_db: Some(0.0), peak_db: 0.0 };
        e.edit(|s| {
            let t = s.tracks.iter_mut().find(|t| t.name == "Gtr").unwrap();
            t.clips = Some(vec![Clip::of_take(&take)]);
            t.takes = vec![take.clone()];
            t.gain_db = -4.0;
            t.pan = 0.5;
            t.tape.on = true;
            Ok(())
        })
        .unwrap();
        let n = e.history().len();
        e.execute(Command::DuplicateTrack { track: "Gtr".into(), name: None, settings_only: false }, Who::You).unwrap();
        e.execute(Command::DuplicateTrack { track: "Gtr".into(), name: Some("Gtr L".into()), settings_only: true }, Who::You).unwrap();
        assert!(e.execute(Command::DuplicateTrack { track: "Gtr".into(), name: Some("kit".into()), settings_only: true }, Who::You).is_err(), "a name in use");
        let s = e.song().unwrap().clone();
        assert_eq!(s.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Kit", "Gtr", "Gtr L", "Gtr 2"], "each copy right after its track");
        let (gtr, whole, bare) = (&s.tracks[1], &s.tracks[3], &s.tracks[2]);
        assert_eq!((whole.gain_db, whole.pan, whole.tape.on, whole.clips().len(), whole.takes.len()), (-4.0, 0.5, true, 1, 1));
        assert_ne!(whole.takes[0].file, gtr.takes[0].file, "its own copy of the take");
        assert!(dir.join(&whole.takes[0].file).is_file() && dir.join(whole.takes[0].di.as_ref().unwrap()).is_file());
        assert!(e.take_audio(whole.id, 1).is_some());
        assert_eq!((bare.gain_db, bare.pan, bare.tape.on, bare.role), (-4.0, 0.5, true, gtr.role));
        assert!(bare.clips().is_empty() && bare.takes.is_empty());
        e.undo();
        e.undo();
        assert_eq!(e.history().len(), n);
        assert_eq!(e.song().unwrap().tracks.len(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_tempo_section_is_a_command_and_undoes() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        e.song = Some(Arc::new(empty_song()));
        e.song_dir = Some(std::env::temp_dir());
        let r = e.execute(Command::SetTempoSection { from: Pos::At("0.5s".into()), to: Pos::At("5s".into()), bpm: 80.0 }, Who::You).unwrap();
        assert!(r.contains("6.0 beats"), "{r}");
        assert_eq!(e.song().unwrap().tempo_sections.len(), 1);
        assert!(e.execute(Command::ClearTempoSection { from: Pos::At("6s".into()), to: Pos::At("7s".into()) }, Who::You).is_err());
        e.execute(Command::ClearTempoSection { from: Pos::At("0s".into()), to: Pos::At("7s".into()) }, Who::You).unwrap();
        assert!(e.song().unwrap().tempo_sections.is_empty());
        e.undo().unwrap();
        assert_eq!(e.song().unwrap().tempo_sections.len(), 1);
    }

    #[test]
    fn a_drum_recording_becomes_notes_and_a_chart_shows_them() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        let song = empty_song();
        let (beat, bar1) = (song.beat_s(), song.bar1_offset_s);
        e.song = Some(Arc::new(song));
        e.song_dir = Some(std::env::temp_dir());
        e.execute(Command::AddTrack { name: "Drums".into(), kind: None }, Who::You).unwrap();
        e.execute(Command::AddTrack { name: "Kit".into(), kind: Some("drums".into()) }, Who::You).unwrap();
        // Four bars of a 50 Hz thump on every beat.
        let mut x = vec![0.0f32; 48_000 * 12];
        for b in 0..16 {
            let at = ((bar1 + 0.5 + b as f64 * beat) * 48_000.0) as usize;
            for i in 0..7200 {
                let t = i as f32 / 48_000.0;
                x[at + i] += (std::f32::consts::TAU * 50.0 * t).sin() * 0.8 * (-t * 25.0).exp();
                x[at + i] += if i < 48 { 0.3 * if i % 2 == 0 { 1.0 } else { -1.0 } } else { 0.0 };
            }
        }
        let id = e.song().unwrap().tracks[0].id;
        e.audio.insert(id, Arc::new(Audio { sample_rate: 48_000, channels: vec![x.clone(), x] }));
        assert!(e.execute(Command::TranscribeDrums { from: "Kit".into(), track: "Kit".into(), ride: None, humanize: None, even: None, from_bar: None, to_bar: None }, Who::You).is_err(), "a drum track has no recording");
        let said = e.execute(Command::TranscribeDrums { from: "Drums".into(), track: "Kit".into(), ride: Some(vec![]), humanize: None, even: None, from_bar: None, to_bar: None }, Who::You).unwrap();
        assert!(said.contains("16 kick"), "{said}");
        let chart = e.execute(Command::DrumChart { track: "Kit".into(), from_bar: 1.0, to_bar: Some(3.0), recording: Some("Drums".into()) }, Who::You).unwrap();
        assert!(chart.contains("bar 2") && !chart.contains("bar 3") && chart.contains("heard   kick"), "{chart}");
        e.undo();
        assert!(e.song().unwrap().tracks[1].notes().is_empty());
        // With the first bar of the recording cut out of the song, the notes are what the
        // song plays: twelve kicks, still on the beats.
        let mut c = Clip::whole(12.0 - 4.0 * beat);
        c.src_s = 4.0 * beat;
        Arc::make_mut(e.song.as_mut().unwrap()).tracks[0].clips = Some(vec![c]);
        let said = e.execute(Command::TranscribeDrums { from: "Drums".into(), track: "Kit".into(), ride: Some(vec![]), humanize: Some(false), even: None, from_bar: None, to_bar: None }, Who::You).unwrap();
        assert!(said.contains("12 kick"), "{said}");
        let s = e.song().unwrap();
        let first = s.tracks[1].notes()[0].t_s;
        assert!((first - (bar1 + 0.5)).abs() < 0.01, "{first}");
    }

    #[test]
    fn a_keyboard_preset_saved_on_one_track_opens_on_another() {
        use aquafire_studio_model::{Instrument, KeysSynth};
        let (mut e, _dir) = drum_engine("keyspreset");
        let run = |e: &mut Engine, json: &str| e.execute(serde_json::from_str(json).unwrap(), Who::You);
        run(&mut e, r#"{"cmd":"add_track","name":"Glass","kind":"vitrum"}"#).unwrap();
        run(&mut e, r#"{"cmd":"add_track","name":"Pad","kind":"keys"}"#).unwrap();
        run(&mut e, r#"{"cmd":"set_keys","track":"Glass","sound":"velvet","set":{"tape":0.7,"beating":0.2}}"#).unwrap();
        assert!(run(&mut e, r#"{"cmd":"save_keys_preset","track":"Glass","name":" "}"#).is_err());
        run(&mut e, r#"{"cmd":"save_keys_preset","track":"Glass","name":"Soft glass"}"#).unwrap();
        let of = |e: &Engine, name: &str| e.song().unwrap().tracks.iter().find(|t| t.name == name).unwrap().midi.clone().unwrap();
        assert_eq!(of(&e, "Glass").profile.as_deref(), Some("Soft glass"));
        // It is the album's: the other track (any song's) takes the synth, sound and controls.
        run(&mut e, r#"{"cmd":"open_keys_preset","track":"Pad","name":"soft GLASS"}"#).unwrap();
        let m = of(&e, "Pad");
        assert_eq!(m.instrument, Instrument::Keys { synth: KeysSynth::Vitrum, sound: "Velvet Glass".into(), set: [("beating".to_string(), 0.2), ("tape".to_string(), 0.7)].into() });
        assert_eq!(m.profile.as_deref(), Some("Soft glass"));
        e.undo().unwrap();
        assert!(matches!(of(&e, "Pad").instrument, Instrument::Keys { synth: KeysSynth::Organ, .. }));
        assert!(run(&mut e, r#"{"cmd":"open_keys_preset","track":"Pad","name":"nothing"}"#).is_err());
        assert!(run(&mut e, r#"{"cmd":"open_keys_preset","track":"Kit","name":"Soft glass"}"#).is_err(), "a drum track has no keys");
        run(&mut e, r#"{"cmd":"delete_keys_preset","name":"Soft glass"}"#).unwrap();
        assert!(run(&mut e, r#"{"cmd":"open_keys_preset","track":"Pad","name":"Soft glass"}"#).is_err());
    }

    #[test]
    fn a_keyboard_track_keeps_its_synth_sound_controls_and_note_lengths() {
        use aquafire_studio_model::{Instrument, KeysSynth};
        let (mut e, dir) = drum_engine("keys");
        let run = |e: &mut Engine, json: &str| e.execute(serde_json::from_str(json).unwrap(), Who::You);
        run(&mut e, r#"{"cmd":"add_track","name":"Organ","kind":"keys"}"#).unwrap();
        let keys = |e: &Engine| match &e.song().unwrap().tracks[1].midi.as_ref().unwrap().instrument {
            Instrument::Keys { synth, sound, set } => (*synth, sound.clone(), set.clone()),
            other => panic!("{other:?}"),
        };
        assert_eq!(keys(&e).0, KeysSynth::Organ);
        // Controls are checked by id and kept in range.
        run(&mut e, r#"{"cmd":"set_keys","track":"Organ","set":{"upper.drawbar8":12,"rotary.speed-preset":2}}"#).unwrap();
        assert_eq!(keys(&e).2.get("upper.drawbar8"), Some(&8.0));
        assert_eq!(keys(&e).2.get("rotary.speed-preset"), Some(&2.0));
        assert!(run(&mut e, r#"{"cmd":"set_keys","track":"Organ","set":{"no.such":1}}"#).is_err());
        assert!(run(&mut e, r#"{"cmd":"set_keys","track":"Kit","set":{"upper.drawbar8":1}}"#).is_err(), "a drum track has no keys");
        // Another synth starts from its own first sound with nothing changed.
        run(&mut e, r#"{"cmd":"set_keys","track":"Organ","synth":"obxf"}"#).unwrap();
        let (k, sound, set) = keys(&e);
        assert_eq!(k, KeysSynth::Obxf);
        assert!(set.is_empty() && !sound.is_empty(), "{sound:?} {set:?}");
        e.undo().unwrap();
        assert_eq!(keys(&e).0, KeysSynth::Organ);
        assert_eq!(keys(&e).2.len(), 2);
        run(&mut e, r#"{"cmd":"set_keys","track":"Organ","reset":true}"#).unwrap();
        assert!(keys(&e).2.is_empty());
        // A written note keeps its length.
        run(&mut e, r#"{"cmd":"edit_notes","track":"Organ","add":[{"bar":1,"key":60,"stop_s":1.5},{"bar":2,"key":64}]}"#).unwrap();
        let s = e.song().unwrap();
        let notes = s.tracks[1].notes();
        assert_eq!(notes.iter().map(|n| (n.key, n.len_s)).collect::<Vec<_>>(), [(60, 1.5), (64, 0.0)]);
        // A note played a little late is quantized onto the grid, and its length set in beats.
        run(&mut e, r#"{"cmd":"edit_notes","track":"Organ","add":[{"bar":3.02,"key":67,"len_s":0.4}]}"#).unwrap();
        assert!(run(&mut e, r#"{"cmd":"quantize","track":"Organ","grid":"1/7"}"#).is_err());
        run(&mut e, r#"{"cmd":"quantize","track":"Organ","from_bar":3,"to_bar":4}"#).unwrap();
        run(&mut e, r#"{"cmd":"set_note_length","track":"Organ","notes":[{"bar":3,"key":67}],"beats":2}"#).unwrap();
        let s = e.song().unwrap();
        let n = s.tracks[1].notes().iter().find(|n| n.key == 67).copied().unwrap();
        assert!((s.s_to_bar(n.t_s) - 3.0).abs() < 1e-6 && (n.len_s - 2.0 * s.beat_s()).abs() < 1e-9);
        assert!(run(&mut e, r#"{"cmd":"quantize","track":"Organ","from_bar":3,"to_bar":4}"#).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn drum_hits_are_written_moved_struck_harder_and_undone() {
        let (mut e, dir) = drum_engine("edit");
        let add = |bar: f64, key: u8| NoteIn { bar, key, vel: 100, nudge_ms: 0.0, stop_s: 0.0 };
        e.execute(Command::EditNotes { track: "Kit".into(), remove: vec![], add: vec![add(1.0, 36), add(1.5, 38), add(1.0, 42)], stroke: None }, Who::You).unwrap();
        assert_eq!(hits(&e), [(1.0, 36, 100), (1.0, 42, 100), (1.5, 38, 100)]);
        // Writing on a hit replaces it; moving is one step.
        e.execute(Command::EditNotes { track: "Kit".into(), remove: vec![], add: vec![NoteIn { vel: 60, ..add(1.0, 36) }], stroke: None }, Who::You).unwrap();
        let label = e.execute(Command::EditNotes { track: "Kit".into(), remove: vec![NoteAt { bar: 1.5, key: 38 }], add: vec![add(1.75, 38)], stroke: None }, Who::You).unwrap();
        assert_eq!(label, "Kit: 1 hit moved (bar 1.75)");
        assert_eq!(hits(&e), [(1.0, 36, 60), (1.0, 42, 100), (1.75, 38, 100)]);
        e.execute(Command::SetVelocity { track: "Kit".into(), notes: vec![NoteAt { bar: 1.75, key: 38 }], vel: None, by: Some(40) }, Who::You).unwrap();
        assert_eq!(hits(&e)[2].2, 127);
        assert!(e.execute(Command::EditNotes { track: "Kit".into(), remove: vec![NoteAt { bar: 9.0, key: 38 }], add: vec![], stroke: None }, Who::You).is_err());
        // One drag (one stroke) is one undo step.
        let n = e.history().len();
        for b in [2.0, 2.25, 2.5] {
            e.execute(Command::EditNotes { track: "Kit".into(), remove: vec![], add: vec![add(b, 42)], stroke: Some(7) }, Who::You).unwrap();
        }
        assert_eq!(e.history().len(), n + 1);
        e.undo();
        assert_eq!(hits(&e).len(), 3);
        e.undo();
        e.undo();
        assert_eq!(hits(&e), [(1.0, 36, 60), (1.0, 42, 100), (1.5, 38, 100)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn feel_changes_what_plays_and_never_the_notes_and_patterns_stamp_on_bar_lines() {
        let (mut e, dir) = drum_engine("feel");
        let add: Vec<NoteIn> = (0..16).map(|i| NoteIn { bar: 1.0 + i as f64 / 8.0, key: if i % 4 == 0 { 36 } else { 42 }, vel: 100, nudge_ms: 0.0, stop_s: 0.0 }).collect();
        e.execute(Command::EditNotes { track: "Kit".into(), remove: vec![], add, stroke: None }, Who::You).unwrap();
        let written = hits(&e);
        let played = |e: &Engine| {
            let s = e.song().unwrap();
            let m = s.tracks[0].midi.as_ref().unwrap();
            m.feel.place(&m.notes, s.bar1_offset_s, s.beat_s(), 48_000.0)
        };
        let plain = played(&e);
        assert_eq!(plain[1].0, 12_000, "an eighth at 120 BPM");
        assert_eq!(e.execute(Command::SetFeel { track: "Kit".into(), preset: Some("live".into()), amount: None, swing: None, swing_on: None, wander_ms: None, loose_ms: None, dynamics: None, kick_ms: None, snare_ms: None, hats_ms: None, toms_ms: None, cymbals_ms: None, seed: None }, Who::You).unwrap(), "Kit feel: Live, 100%");
        assert_ne!(played(&e), plain);
        assert_eq!(hits(&e), written);
        // Bars 1–2 as a pattern, three times from bar 5.
        e.execute(Command::SavePattern { track: "Kit".into(), name: "Eighths".into(), from_bar: 1.0, bars: 2 }, Who::You).unwrap();
        e.execute(Command::StampPattern { track: "Kit".into(), name: "eighths".into(), at_bar: 5.0, times: Some(3), replace: None }, Who::You).unwrap();
        let h = hits(&e);
        assert_eq!(h.len(), 16 * 4);
        let kicks: Vec<f64> = h.iter().filter(|n| n.1 == 36 && n.0 >= 5.0).map(|n| n.0).collect();
        assert_eq!(kicks, [5.0, 5.5, 6.0, 6.5, 7.0, 7.5, 8.0, 8.5, 9.0, 9.5, 10.0, 10.5]);
        // Stamping again over the same bars replaces them.
        e.execute(Command::StampPattern { track: "Kit".into(), name: "Eighths".into(), at_bar: 5.0, times: None, replace: None }, Who::You).unwrap();
        assert_eq!(hits(&e).len(), 16 * 4);
        e.execute(Command::ExportMidi { track: "Kit".into(), path: "out".into(), from_bar: None, to_bar: None }, Who::You).unwrap();
        assert_eq!(midi::read_notes(&dir.join("out.mid")).unwrap().len(), 16 * 4);
        e.execute(Command::DeletePattern { name: "Eighths".into() }, Who::You).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn merging_tracks_bounces_them_into_one_and_undoes() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Engine::new(dir.clone());
        e.set_autosave(false);
        let mut song = empty_song();
        song.length_s = 1.0;
        let stem = |id: u32, name: &str, pan: f32, mute: bool| Track { id, name: name.into(), role: Role::Guitar, source: Source::Stem, file: PathBuf::new(), gain_db: -6.0, pan, mute, solo: false, clips: Some(vec![Clip::whole(1.0)]), takes: vec![], group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() };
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
    fn a_tracks_eq_is_heard_in_playback_and_bounces_and_undoes() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-eq-{}", std::process::id()));
        let mut e = Engine::new(dir.clone());
        e.set_autosave(false);
        let mut song = empty_song();
        song.length_s = 1.0;
        song.tracks = vec![Track { id: 0, name: "Bass".into(), role: Role::Bass, source: Source::Stem, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(1.0)]), takes: vec![], group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() }];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(dir);
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 100.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
        let src = Arc::new(project::Audio { sample_rate: 48_000, channels: vec![tone] });
        e.audio.insert(0, src.clone());
        let rms = |a: &Audio| (a.channels[0][24_000..].iter().map(|v| v * v).sum::<f32>() / 24_000.0).sqrt();
        let set = |band: Option<usize>, kind: Option<&str>, hz: Option<f32>, on: Option<bool>| Command::SetEq { track: "bass".into(), on, gain_db: None, bands: None, band, kind: kind.map(String::from), hz, db: None, q: None, band_on: None, remove: false, clear: false };
        assert_eq!(e.execute(set(Some(1), Some("low_cut"), Some(1000.0), None), Who::You).unwrap(), "Bass EQ: 1 band");
        assert!(e.execute(set(Some(3), None, Some(1000.0), None), Who::You).is_err(), "bands are added one at a time");
        // A bounce waits for it.
        let s = e.song().unwrap().clone();
        let now = e.eq_now(&s, e.mix_tracks(&s, None));
        assert!(rms(&now[0].audio) < rms(&src) * 0.1, "100 Hz under a 1 kHz low cut: {} of {}", rms(&now[0].audio), rms(&src));
        // Playback gets it as soon as it is made.
        let mut heard = false;
        for _ in 0..200 {
            e.publish();
            if !Arc::ptr_eq(&e.render.load().tracks[0].audio, &src) {
                heard = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            e.eq.lock().unwrap().poll();
        }
        assert!(heard && rms(&e.render.load().tracks[0].audio) < rms(&src) * 0.1);
        // Off: the track's own audio again.
        e.execute(set(None, None, None, Some(false)), Who::You).unwrap();
        assert!(Arc::ptr_eq(&e.render.load().tracks[0].audio, &src));
        e.undo();
        e.undo();
        assert!(e.song().unwrap().tracks[0].eq.is_unset(), "undo takes the EQ away");
        assert!(Arc::ptr_eq(&e.render.load().tracks[0].audio, &src));
    }

    #[test]
    fn a_changed_stack_plays_live_until_its_copy_is_made() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-live-strip-{}", std::process::id()));
        let mut e = Engine::new(dir.clone());
        e.set_autosave(false);
        let mut song = empty_song();
        song.length_s = 1.0;
        song.tracks = vec![Track { id: 0, name: "Bass".into(), role: Role::Bass, source: Source::Stem, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(1.0)]), takes: vec![], group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() }];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(dir);
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 100.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
        let src = Arc::new(project::Audio { sample_rate: 48_000, channels: vec![tone] });
        e.audio.insert(0, src.clone());
        e.publish();
        assert!(e.render.load().live_strips.is_empty(), "nothing to run: the track has no stack");
        let cut = |hz: f32| Command::SetEq { track: "bass".into(), on: None, gain_db: None, bands: None, band: Some(1), kind: Some("low_cut".into()), hz: Some(hz), db: None, q: None, band_on: None, remove: false, clear: false };
        let heard = |e: &Engine| {
            let state = e.render.load_full();
            let t = render::Transport::default();
            t.set_playing(true);
            let (mut l, mut r) = (vec![0.0f32; 24_000], vec![0.0f32; 24_000]);
            for i in (0..24_000).step_by(64) {
                let n = 64.min(24_000 - i);
                render::render_block(&state, &t, &mut l[i..i + n], &mut r[i..i + n]);
            }
            (l[12_000..].iter().map(|v| v * v).sum::<f32>() / 12_000.0).sqrt()
        };
        let dry = heard(&e);
        // The cut is in what plays before any copy exists.
        e.execute(cut(1000.0), Who::You).unwrap();
        {
            let state = e.render.load();
            assert_eq!(state.live_strips.len(), 1);
            assert!(!state.live_strips[0].leaving && state.live_strips[0].covers == 1);
            assert!(Arc::ptr_eq(&state.tracks[0].audio, &src), "the copy is not made yet");
            assert_eq!(e.live_tracks(), vec![0]);
        }
        assert!(heard(&e) < dry * 0.1, "100 Hz under a 1 kHz low cut, live: {} of {dry}", heard(&e));
        // The copy arrives: the strip fades out under it and goes.
        for _ in 0..300 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if e.eq.lock().unwrap().poll() {
                break;
            }
        }
        e.publish();
        assert!(!Arc::ptr_eq(&e.render.load().tracks[0].audio, &src), "the copy plays");
        assert!(e.render.load().live_strips.iter().all(|s| s.leaving), "the strip is on its way out");
        std::thread::sleep(strip::LEAVE + std::time::Duration::from_millis(20));
        assert!(e.live_strips.values().any(|l| l.left()));
        e.publish();
        assert!(e.render.load().live_strips.is_empty());
        assert!(heard(&e) < dry * 0.1);
        // A knob that keeps moving is heard live each time, and one copy is made when it rests.
        let copy = e.render.load().tracks[0].audio.clone();
        for hz in [30.0, 25.0, 20.0] {
            e.execute(cut(hz), Who::You).unwrap();
            assert!(!e.eq.lock().unwrap().poll(), "no copy is started while it moves");
        }
        assert_eq!(e.render.load().live_strips.len(), 1);
        assert!(Arc::ptr_eq(&e.render.load().tracks[0].audio, &copy), "the copy before stays under it");
        assert!(heard(&e) > dry * 0.8, "the cut is down at 20 Hz, live: {} of {dry}", heard(&e));
        std::thread::sleep(std::time::Duration::from_millis(450));
        assert!(e.eq.lock().unwrap().poll(), "it has rested: the copy is due");
        let _ = std::fs::remove_dir_all(e.song_dir.clone().unwrap());
    }

    #[test]
    fn a_tracks_tape_is_heard_in_playback_and_bounces_and_switches_off() {
        if !aquafire_studio_plugins::tape::installed() {
            eprintln!("skipped: the tape plugin is not on LV2_PATH");
            return;
        }
        let dir = std::env::temp_dir().join(format!("aquafire-studio-tape-{}", std::process::id()));
        let mut e = Engine::new(dir.clone());
        e.set_autosave(false);
        let mut song = empty_song();
        song.length_s = 1.0;
        song.tracks = vec![Track { id: 0, name: "Vox".into(), role: Role::Guitar, source: Source::Stem, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(1.0)]), takes: vec![], group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() }];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(dir);
        let tone: Vec<f32> = (0..48_000).map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5).collect();
        let src = Arc::new(project::Audio { sample_rate: 48_000, channels: vec![tone] });
        e.audio.insert(0, src.clone());
        let rms = |a: &Audio| (a.channels[0][24_000..].iter().map(|v| v * v).sum::<f32>() / 24_000.0).sqrt();
        let set = |on: Option<bool>, drive: Option<f32>| Command::SetTape { track: "vox".into(), on, drive, saturation: None, bias: None, speed_ips: None, warmth: None, wow: None, flutter: None, hiss: None, mix: None, level_db: None, reset: false };
        // Knobs alone change nothing that is heard: the machine is off.
        e.execute(set(None, Some(0.8)), Who::You).unwrap();
        assert!(Arc::ptr_eq(&e.render.load().tracks[0].audio, &src));
        assert_eq!(e.execute(set(Some(true), None), Who::You).unwrap(), "Vox tape: 15 ips · drive 80%");
        // A bounce waits for it: still one channel, as loud as before, no longer a pure tone.
        let s = e.song().unwrap().clone();
        let now = e.eq_now(&s, e.mix_tracks(&s, None));
        assert_eq!(now[0].audio.channels.len(), 1);
        assert!((rms(&now[0].audio) / rms(&src) - 1.0).abs() < 0.05, "{} of {}", rms(&now[0].audio), rms(&src));
        assert_ne!(now[0].audio.channels[0][24_000..24_100], src.channels[0][24_000..24_100]);
        // Off: the track's own audio again.
        e.execute(set(Some(false), None), Who::You).unwrap();
        assert!(Arc::ptr_eq(&e.render.load().tracks[0].audio, &src));
        assert_eq!(e.song().unwrap().tracks[0].tape.drive, 0.8, "off keeps the knobs");
    }

    #[test]
    fn a_track_is_tuned_to_the_stem_it_follows() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        let mut song = empty_song();
        song.length_s = 2.0;
        song.tracks = vec![Track { id: 0, name: "Vox".into(), role: Role::LeadVocal, source: Source::Stem, file: PathBuf::new(), gain_db: -3.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(2.0)]), takes: Vec::new(), group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() }];
        let mut stem = song.tracks[0].clone();
        (stem.id, stem.name, stem.mute) = (1, "Lead stem".into(), true);
        song.tracks[0].source = Source::Recorded;
        song.tracks.push(stem);
        e.song = Some(Arc::new(song));
        let dir = std::env::temp_dir().join(format!("aquafire-studio-tune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        e.song_dir = Some(dir.clone());
        let voice = |hz: f32| -> Vec<f32> { (0..96_000).map(|i| (1..=6).map(|h| (std::f32::consts::TAU * hz * h as f32 * i as f32 / 48_000.0).sin() / h as f32).sum::<f32>() * 0.2).collect() };
        // Sung 35 cents sharp of the stem's A, an octave under it.
        e.audio.insert(0, Arc::new(project::Audio { sample_rate: 48_000, channels: vec![voice(220.0 * 2f32.powf(0.35 / 12.0))] }));
        e.audio.insert(1, Arc::new(project::Audio { sample_rate: 48_000, channels: vec![voice(440.0)] }));
        e.publish();
        let pitch = |e: &Engine| {
            let s = e.song().unwrap();
            let f0 = an::harmony::track_pitch(&e.line_of(&s, 0).unwrap(), 48_000);
            let mut sung: Vec<f32> = f0.into_iter().filter(|v| *v > 0.0).collect();
            sung.sort_by(f32::total_cmp);
            sung[sung.len() / 2]
        };
        let tune = |on, to: Option<&str>, amount| Command::Tune { track: "vox".into(), on, to: to.map(String::from), amount, key: None };
        assert!(e.execute(tune(None, Some("vox"), None), Who::You).is_err(), "not to itself");
        // With nothing said it follows the only sung stem, all the way.
        let said = e.execute(tune(None, None, None), Who::You).unwrap();
        assert!(said.starts_with("Vox tuned 100% to Lead stem: 100% of the singing follows Lead stem; it was 3") && said.ends_with("cents off on average"), "{said}");
        assert!((pitch(&e) - 220.0).abs() < 0.7, "{}", pitch(&e));
        assert!(e.summary().unwrap().tracks[0].contains("tuned 100% to Lead stem"));
        // Half way; off; and undo brings each back.
        e.execute(tune(None, None, Some(50.0)), Who::You).unwrap();
        assert!((pitch(&e) - 220.0 * 2f32.powf(0.175 / 12.0)).abs() < 0.7, "{}", pitch(&e));
        assert_eq!(e.execute(tune(Some(false), None, None), Who::You).unwrap(), "Vox plays as it was sung");
        assert!((pitch(&e) - 220.0 * 2f32.powf(0.35 / 12.0)).abs() < 0.7);
        e.undo().unwrap();
        e.undo().unwrap();
        assert!((pitch(&e) - 220.0).abs() < 0.7, "{}", pitch(&e));
        // One held note, played on the A. Its second half set by hand to B: two notes, the
        // second where it was put, and the first as it was. Undo and it is one again.
        let notes = |e: &Engine| e.tune_view(0).unwrap().notes;
        assert_eq!(notes(&e).len(), 1);
        assert!((notes(&e)[0].sung - 57.35).abs() < 0.03 && (notes(&e)[0].plays - 57.0).abs() < 0.03 && !notes(&e)[0].by_hand, "{:?}", notes(&e));
        let note = |from: Option<&str>, to: Option<&str>, pitch: Option<&str>| Command::SetTuneNote { track: "vox".into(), from: from.map(|p| Pos::At(p.into())), to: to.map(|p| Pos::At(p.into())), pitch: pitch.map(String::from) };
        assert!(e.execute(note(Some("1s"), None, Some("B3")), Who::You).is_err());
        assert!(e.execute(note(Some("1s"), Some("2s"), Some("H3")), Who::You).is_err());
        assert_eq!(e.execute(note(Some("1s"), Some("2s"), Some("B3")), Who::You).unwrap(), "Vox sings B3 over bars 1.50 to 2.00");
        let now = notes(&e);
        assert_eq!(now.len(), 2, "{now:?}");
        assert!((now[0].plays - 57.0).abs() < 0.03 && !now[0].by_hand && (now[1].plays - 59.0).abs() < 0.03 && now[1].by_hand && (now[1].from_s - 1.0).abs() < 0.04, "{now:?}");
        assert!(e.summary().unwrap().tracks[0].contains("tuned 100% to Lead stem, 1 note set by hand"));
        let listed = e.execute(Command::TuneNotes { track: "vox".into(), from: None, to: None }, Who::You).unwrap();
        assert!(listed.starts_with("Vox: 2 notes") && listed.contains("A3 +35 → B3; A3 (set by hand)"), "{listed}");
        // What plays there is the B.
        let late = |e: &Engine| {
            let line = e.line_of(&e.song().unwrap(), 0).unwrap();
            let mut late: Vec<f32> = an::harmony::track_pitch(&line[60_000..], 48_000).into_iter().filter(|v| *v > 0.0).collect();
            late.sort_by(f32::total_cmp);
            late[late.len() / 2]
        };
        assert!((late(&e) - 246.94).abs() < 1.0, "{}", late(&e));
        assert_eq!(e.execute(note(None, None, None), Who::You).unwrap(), "Vox has no notes set by hand any more");
        assert_eq!(notes(&e).len(), 1);
        e.undo().unwrap();
        assert_eq!(notes(&e).len(), 2);
        assert!((late(&e) - 246.94).abs() < 1.0, "{}", late(&e));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_harmony_is_a_new_track_sung_from_the_line() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-harmony-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        let mut song = empty_song();
        song.length_s = 2.0;
        song.tracks = vec![Track { id: 0, name: "Vox".into(), role: Role::LeadVocal, source: Source::Stem, file: PathBuf::new(), gain_db: -3.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(2.0)]), takes: Vec::new(), group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() }];
        song.tracks[0].strip.send_db = Some(-12.0);
        e.song = Some(Arc::new(song));
        e.song_dir = Some(dir.clone());
        // A voice-like A (220 Hz).
        let line: Vec<f32> = (0..96_000).map(|i| (1..=6).map(|h| (std::f32::consts::TAU * 220.0 * h as f32 * i as f32 / 48_000.0).sin() / h as f32).sum::<f32>() * 0.2).collect();
        e.audio.insert(0, Arc::new(project::Audio { sample_rate: 48_000, channels: vec![line] }));
        e.publish();

        let harm = |steps, semitones, key: Option<&str>| Command::Harmonize { track: "vox".into(), steps, semitones, key: key.map(String::from), name: None, parallel: true };
        assert!(e.execute(harm(Some(2), Some(4.0), None), Who::You).is_err(), "steps or semitones");
        assert!(e.execute(harm(None, None, Some("H flat")), Who::You).is_err());
        assert_eq!(e.execute(harm(None, None, Some("A major")), Who::You).unwrap(), "Vox harmony: Vox sung a third above in A major");
        let s = e.song().unwrap();
        let t = &s.tracks[1];
        assert_eq!((t.name.as_str(), t.role, t.gain_db, t.strip.send_db), ("Vox harmony", Role::BackingVocal, -9.0, Some(-12.0)));
        assert!(dir.join(&t.file).exists());
        // A's third in A major is C#.
        let f0 = an::harmony::track_pitch(&e.audio[&t.id].channels[0], 48_000);
        let mut sung: Vec<f32> = f0.iter().copied().filter(|v| *v > 0.0).collect();
        sung.sort_by(f32::total_cmp);
        assert!((sung[sung.len() / 2] - 277.18).abs() < 3.0, "{}", sung[sung.len() / 2]);
        assert_eq!(e.execute(harm(None, Some(-12.0), None), Who::You).unwrap(), "Vox harmony 2: Vox sung 12 semitones below");
        e.undo();
        // Changed and sung again: the same track in the same place, a third below (F#) now.
        let set = |steps, from: Option<&str>, to: Option<&str>, silent| Command::SetHarmony { track: "vox harmony".into(), steps, semitones: None, key: None, from: from.map(|p| Pos::At(p.into())), to: to.map(|p| Pos::At(p.into())), silent, whole: false, voice: None };
        assert_eq!(e.execute(set(Some(-2), None, None, false), Who::You).unwrap(), "Vox harmony sung again: a third below in A major");
        let s = e.song().unwrap();
        let t = &s.tracks[1];
        assert_eq!((s.tracks.len(), t.name.as_str(), t.gain_db), (2, "Vox harmony", -9.0));
        let f0 = an::harmony::track_pitch(&e.audio[&t.id].channels[0], 48_000);
        let mut sung: Vec<f32> = f0.iter().copied().filter(|v| *v > 0.0).collect();
        sung.sort_by(f32::total_cmp);
        assert!((sung[sung.len() / 2] - 185.0).abs() < 3.0, "{}", sung[sung.len() / 2]);
        // A stretch that does not sing, and one that sings something else.
        assert!(e.execute(set(None, Some("1s"), Some("2s"), false), Who::You).is_err(), "a stretch says what it sings");
        e.execute(set(None, Some("1s"), Some("2s"), true), Who::You).unwrap();
        e.execute(set(Some(2), Some("0s"), Some("0.5s"), false), Who::You).unwrap();
        let s = e.song().unwrap();
        let t = &s.tracks[1];
        assert_eq!(t.harmony.as_ref().unwrap().parts.len(), 2);
        let a = &e.audio[&t.id].channels[0];
        assert!(a[52_800..91_200].iter().all(|v| *v == 0.0) && a[30_000..40_000].iter().any(|v| v.abs() > 0.01));
        // As a second voice: the same track again, a moment behind the line now.
        let said = e.execute(Command::SetHarmony { track: "vox harmony".into(), steps: None, semitones: None, key: None, from: None, to: None, silent: false, whole: true, voice: Some(true) }, Who::You).unwrap();
        assert!(said.ends_with("in A major, as a second voice"), "{said}");
        let s = e.song().unwrap();
        let voice = s.tracks.iter().find(|t| t.name == "Vox harmony").unwrap();
        assert!(voice.harmony.as_ref().unwrap().voice && e.audio[&voice.id].channels[0][..480].iter().all(|v| *v == 0.0));
        assert!(e.execute(Command::SetHarmony { track: "vox".into(), steps: Some(2), semitones: None, key: None, from: None, to: None, silent: false, whole: false, voice: None }, Who::You).is_err(), "not a harmony track");
        for _ in 0..5 {
            e.undo();
        }
        assert_eq!(e.song().unwrap().tracks.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rides_a_compressor_and_a_reverb_send_are_set_played_and_undone() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        let mut song = empty_song();
        song.length_s = 10.0;
        song.tracks = vec![Track { id: 0, name: "Vox".into(), role: Role::Guitar, source: Source::Stem, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(10.0)]), takes: vec![], group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() }];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(std::env::temp_dir());
        let src = Arc::new(project::Audio { sample_rate: 48_000, channels: vec![(0..480_000).map(|i| (i as f32 * 0.05).sin() * 0.25).collect()] });
        e.audio.insert(0, src.clone());
        e.publish();

        // A fade out over the last two seconds; then a dip in the middle that leaves it alone.
        let ride = |from: &str, to: &str, from_db, to_db| Command::RideVolume { track: "vox".into(), from: Pos::At(from.into()), to: Pos::At(to.into()), from_db, to_db };
        assert_eq!(e.execute(ride("8s", "10s", None, -60.0), Who::You).unwrap(), "Vox volume rides from +0.0 dB to silence");
        e.execute(ride("2s", "4s", Some(-6.0), -6.0), Who::You).unwrap();
        let strip = e.song().unwrap().tracks[0].strip.clone();
        assert_eq!((strip.ride_db(1.0), strip.ride_db(3.0), strip.ride_db(6.0), strip.ride_db(10.0)), (0.0, -6.0, 0.0, -60.0));
        let st = e.render.load();
        assert!((st.rides[0].at(144_000) - 0.501).abs() < 0.002);
        assert_eq!(st.rides[0].at(480_000), 0.0);
        // All of them replaced, and undone.
        let n = e.history().len();
        e.execute(Command::SetRides { track: "Vox".into(), points: vec![RidePoint { at: Pos::At("1s".into()), db: -3.0 }], stroke: Some(1) }, Who::You).unwrap();
        e.execute(Command::SetRides { track: "Vox".into(), points: vec![RidePoint { at: Pos::At("1s".into()), db: -4.0 }], stroke: Some(1) }, Who::You).unwrap();
        assert_eq!(e.history().len(), n + 1, "one drag is one undo step");
        assert_eq!(e.song().unwrap().tracks[0].strip.ride_db(5.0), -4.0);
        e.undo().unwrap();
        assert_eq!(e.song().unwrap().tracks[0].strip, strip);
        e.execute(Command::SetRides { track: "Vox".into(), points: vec![], stroke: None }, Who::You).unwrap();
        // A reverb swell needs a send, then is its own line.
        let swell = || Command::RideSend { track: "Vox".into(), from: Pos::At("6s".into()), to: Pos::At("8s".into()), from_db: None, to_db: 12.0 };
        assert!(e.execute(swell(), Who::You).is_err());
        e.execute(Command::SetSend { track: "Vox".into(), db: Some(-10.0) }, Who::You).unwrap();
        assert_eq!(e.execute(swell(), Who::You).unwrap(), "Vox reverb send rides from +0.0 dB to +12.0 dB (on top of its send)");
        assert_eq!(e.song().unwrap().tracks[0].strip.send_ride_db(7.0), 6.0);
        assert_eq!(e.execute(Command::SetSendRides { track: "Vox".into(), points: vec![] }, Who::You).unwrap(), "Vox reverb send: steady");
        e.execute(Command::SetSend { track: "Vox".into(), db: None }, Who::You).unwrap();
        assert!(e.render.load().rides[0].0.is_empty());

        // The compressor and the send change what the track plays: a stereo copy with a tail.
        assert!(Arc::ptr_eq(&e.render.load().tracks[0].audio, &src));
        assert_eq!(e.execute(Command::SetSend { track: "Vox".into(), db: Some(-12.0) }, Who::You).unwrap(), "Vox reverb send -12.0 dB");
        e.execute(Command::SetCompressor { track: "Vox".into(), on: Some(true), threshold_db: Some(-30.0), ratio: Some(4.0), attack_ms: None, release_ms: None, makeup_db: None }, Who::You).unwrap();
        assert!(e.execute(Command::SetReverb { kind: Some("plate".into()), decay_s: Some(2.0), predelay_ms: None, tone: None, level_db: None }, Who::You).unwrap().starts_with("Reverb: Plate, 2.0 s"));
        let s = e.song().unwrap().clone();
        let now = e.eq_now(&s, e.mix_tracks(&s, None));
        assert_eq!(now[0].audio.channels.len(), 2);
        let rms = |a: &Audio| (a.channels[0][24_000..48_000].iter().map(|v| v * v).sum::<f32>() / 24_000.0).sqrt();
        assert!(rms(&now[0].audio) < rms(&src) * 0.7);
        e.execute(Command::SetSend { track: "Vox".into(), db: None }, Who::You).unwrap();
        // An echo: on with what is given, the rest as it was, and off.
        let echo = |on, beats, feedback| Command::SetEcho { track: "Vox".into(), on, beats, feedback, level_db: None, high_cut_hz: None, stereo: None };
        assert_eq!(e.execute(echo(None, Some(0.75), None), Who::You).unwrap(), "Vox echo: dotted 1/8, feedback 30%, -14.0 dB, repeats cut above 4000 Hz");
        e.execute(echo(None, None, Some(3.0)), Who::You).unwrap();
        let got = e.song.as_ref().unwrap().tracks[0].strip.echo.unwrap();
        assert_eq!((got.beats, got.feedback), (0.75, 0.9));
        let wide = Command::SetEcho { track: "Vox".into(), on: None, beats: None, feedback: None, level_db: None, high_cut_hz: None, stereo: Some(true) };
        assert!(e.execute(wide, Who::You).unwrap().ends_with("side to side"));
        assert!(e.song.as_ref().unwrap().tracks[0].strip.echo.unwrap().stereo);
        assert_eq!(e.execute(echo(Some(false), None, None), Who::You).unwrap(), "Vox echo off");
        // A de-esser: the same way.
        let deess = |on, amount_db| Command::SetDeEsser { track: "Vox".into(), on, freq_hz: None, amount_db };
        assert_eq!(e.execute(deess(None, Some(30.0)), Who::You).unwrap(), "Vox de-esser: up to 18.0 dB off above 6000 Hz");
        assert_eq!(e.execute(deess(Some(false), None), Who::You).unwrap(), "Vox de-esser off");
        assert!(e.song.as_ref().unwrap().tracks[0].strip.deess.is_none());
        let gate = |on, range_db| Command::SetGate { track: "Vox".into(), on, threshold_db: None, range_db };
        assert_eq!(e.execute(gate(None, Some(60.0)), Who::You).unwrap(), "Vox gate: up to 40 dB down under -45 dB");
        assert_eq!(e.execute(gate(Some(false), None), Who::You).unwrap(), "Vox gate off");
        assert!(e.song.as_ref().unwrap().tracks[0].strip.echo.is_none());
        assert_eq!(e.execute(Command::SetSpread { track: "Vox".into(), percent: 60.0 }, Who::You).unwrap(), "Vox spread 60%");
        assert!((e.song.as_ref().unwrap().tracks[0].strip.spread - 0.6).abs() < 1e-6);
        assert!(e.execute(Command::SetSpread { track: "Vox".into(), percent: 140.0 }, Who::You).is_err());
        assert_eq!(e.execute(Command::SetSpread { track: "Vox".into(), percent: 0.0 }, Who::You).unwrap(), "Vox spread off");
        e.execute(Command::SetCompressor { track: "Vox".into(), on: Some(false), threshold_db: None, ratio: None, attack_ms: None, release_ms: None, makeup_db: None }, Who::You).unwrap();
        assert!(Arc::ptr_eq(&e.render.load().tracks[0].audio, &src));
        assert!(e.execute(Command::SetReverb { kind: Some("cave".into()), decay_s: None, predelay_ms: None, tone: None, level_db: None }, Who::You).is_err());
    }

    #[test]
    fn groups_keep_their_tracks_together_and_act_on_them() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        let mut song = empty_song();
        let tr = |id: u32, name: &str| Track { id, name: name.into(), role: Role::Guitar, source: Source::Stem, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(1.0)]), takes: vec![], group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() };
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
    fn a_take_plays_from_where_the_playing_starts_in_its_lead_in() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        e.song = Some(Arc::new(empty_song()));
        e.song_dir = Some(std::env::temp_dir());
        e.execute(Command::AddTrack { name: "Gtr".into(), kind: None }, Who::You).unwrap();
        let id = e.armed().unwrap();
        let clip = |e: &Engine| e.song.as_ref().unwrap().track(id).unwrap().clips.clone().unwrap();
        // A bar of lead-in (2 s at 120) before a pass from 8 s, with nothing played in it:
        // the take holds it, the clip starts with the pass.
        let quiet = record::TakeDone { lead_frames: 96_000, ..take_done(id, 1, 1, 6.0, 10.0) };
        e.add_take(quiet).unwrap();
        let c = clip(&e);
        assert_eq!((c.len(), c[0].start_s, c[0].src_s, c[0].len_s), (1, 8.0, 2.0, 8.0));
        // Coming in half a second early: the clip starts just ahead of the first note.
        let early = record::TakeDone { lead_frames: 96_000, played_frame: Some(72_000), ..take_done(id, 2, 2, 6.0, 10.0) };
        let said = e.add_take(early).unwrap();
        assert!(said.contains("coming in 0.53 s early"), "{said}");
        let c = clip(&e);
        assert!((c[0].start_s - 7.47).abs() < 1e-9 && (c[0].src_s - 1.47).abs() < 1e-9 && (c[0].end_s() - 16.0).abs() < 1e-9, "{c:?}");
        let k = &e.song.as_ref().unwrap().track(id).unwrap().takes[1];
        assert_eq!((k.start_s, k.len_s), (6.0, 10.0));
    }

    #[test]
    fn takes_play_where_they_were_recorded_and_can_be_picked_deleted_and_undone() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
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
            master: Default::default(),
            practice: Default::default(),
            groups: Vec::new(),
            tempo_sections: Vec::new(),
            reverb: Default::default(),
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

        // Deleting the recorded piece takes every attempt of that run with it.
        let m = e.execute(Command::DeleteClip { track: "Gtr".into(), at_bar: 6.0.into() }, Who::You).unwrap();
        assert!(m.contains("with its 3 takes"), "{m}");
        let t = e.song().unwrap().track(id).unwrap();
        assert_eq!(t.takes.iter().map(|k| k.number).collect::<Vec<_>>(), vec![4], "the other run stays");
        assert_eq!((t.take_at(9.0), t.take_at(21.0)), (None, Some(4)));
        e.undo();
        let t = e.song().unwrap().track(id).unwrap();
        assert_eq!((t.takes.len(), t.take_at(9.0)), (4, Some(1)), "undo brings the piece and its takes back");
        // Half of a split piece: the take the other half plays stays, the spare attempts go.
        e.execute(Command::SplitClip { track: "Gtr".into(), bar: 7.0.into() }, Who::You).unwrap();
        let m = e.execute(Command::DeleteClip { track: "Gtr".into(), at_bar: 8.0.into() }, Who::You).unwrap();
        assert!(m.contains("with its 2 takes"), "{m}");
        let t = e.song().unwrap().track(id).unwrap();
        assert_eq!(t.takes.iter().map(|k| k.number).collect::<Vec<_>>(), vec![1, 4]);
        assert_eq!((t.take_at(9.0), t.take_at(13.0)), (Some(1), None));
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
        // Time taken out: the two sides meet, and the first plays on under the second.
        let mut c = vec![Clip::whole(10.0)];
        clip_edit::remove_time(&mut c, 4.0, 5.0);
        c[0].fade_out_s = 0.005;
        c[1].fade_in_s = 0.005;
        let r = render_clips(&c, 480_000, sr);
        assert_eq!((r[0].len, r[0].fade_out, r[1].start, r[1].fade_in), (192_000 + 240, 240, 192_000, 240), "a crossfade at the join");
        assert_eq!((r[0].fade_in, r[1].fade_out), (0, 0));
        assert!(r[0].cross_out && r[1].cross_in && !r[0].cross_in);
        let (a, b) = (r[0].fade_gain(r[0].len - 120), r[1].fade_gain(120));
        assert!((a * a + b * b - 1.0).abs() < 0.02, "level power through the join: {a} {b}");
    }

    #[test]
    fn positions_read_like_the_user_says_them() {
        use aquafire_studio_model::{Click, Section, SyncMode};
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
            master: Default::default(),
            practice: Default::default(),
            groups: Vec::new(),
            tempo_sections: Vec::new(),
            reverb: Default::default(),
        };
        let at = |t: &str| resolve_pos(&s, &Pos::At(t.into())).unwrap();
        assert_eq!(resolve_pos(&s, &Pos::Bar(2.5)).unwrap(), 4.0);
        // Bar 0 is where To the beginning goes: the start, not a bar before bar 1.
        assert!(is_very_start(&Pos::Bar(0.0)) && !is_very_start(&Pos::Bar(1.0)) && !is_very_start(&Pos::At("0".into())));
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

    /// Eighth notes at 120 for 8 bars as plucked tones, each bar on its own root, with bar
    /// `drag` (from 0) late by `ms`.
    fn plucked(drag: usize, ms: f64) -> Audio {
        let sr = 48_000.0f64;
        let mut x = vec![0.0f32; (16.5 * sr) as usize];
        for b in 0..8 {
            for k in 0..8 {
                let t = 0.1 + b as f64 * 2.0 + k as f64 * 0.25 + if b == drag { ms / 1000.0 } else { 0.0 };
                let hz = [110.0, 146.83, 164.81, 130.81][b % 4];
                let a = (t * sr) as usize;
                for i in 0..(0.22 * sr) as usize {
                    let s = i as f32 / sr as f32;
                    x[a + i] += 0.4 * (s * 400.0).min(1.0) * (-s * 9.0).exp() * (1..=4).map(|h| (2.0 * std::f32::consts::PI * hz * h as f32 * s).sin() / h as f32).sum::<f32>();
                }
            }
        }
        Audio { sample_rate: 48_000, channels: vec![x] }
    }

    #[test]
    fn takes_are_graded_against_their_reference_and_a_critique_can_be_dismissed() {
        let dir = std::env::temp_dir().join(format!("sf-grade-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("audio/gtr")).unwrap();
        let mut e = Engine::new(dir.join("album"));
        e.set_autosave(false);
        let take = |id: u32, file: &str| Take { id, number: id, group: 1, file: file.into(), di: None, start_s: 0.0, len_s: 16.5, lead_s: 0.0, tone: String::new(), tone_key: None, level_db: Some(0.0), peak_db: -6.0 };
        let track = |id: u32, name: &str, source: Source, takes: Vec<Take>| Track { id, name: name.into(), role: Role::Guitar, source, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: None, takes, group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() };
        let mut song = empty_song();
        song.tracks = vec![track(1, "Guitar", Source::Stem, vec![]), track(2, "Rhythm", Source::Recorded, vec![take(1, "audio/gtr/take-1.wav"), take(2, "audio/gtr/take-2.wav")])];
        song.tracks[1].clips = Some(vec![Clip::of_take(&song.tracks[1].takes[1])]);
        e.song = Some(Arc::new(song));
        e.song_dir = Some(dir.clone());
        e.audio.insert(1, Arc::new(plucked(99, 0.0)));
        // Take 1 is with the reference; take 2 drags bar 6 by 45 ms. One in memory, one on disk.
        e.takes.insert((2, 1), Arc::new(plucked(99, 0.0)));
        project::write_wav(&dir.join("audio/gtr/take-2.wav"), &plucked(5, 45.0)).unwrap();

        assert!(e.execute(Command::GradeTrack { track: "Guitar".into(), take: None }, Who::You).is_err());
        let said = e.execute(Command::GradeTrack { track: "Rhythm".into(), take: None }, Who::You).unwrap();
        assert!(said.starts_with("Rhythm against Guitar") && said.contains("Best of the 2 takes over bars 1 to 9: take 1"), "{said}");
        assert!(said.contains("bar 6 [late] Bar 6: behind the reference"), "{said}");
        let t = e.song().unwrap().tracks[1].clone();
        // With no link, the only stem of its kind was taken and is now linked.
        assert_eq!(t.reference, Some(1));
        let (one, two) = (t.grade(1).unwrap().clone(), t.grade(2).unwrap().clone());
        assert!(one.score >= 98 && two.score < one.score && one.marks.is_empty(), "{} {}", one.score, two.score);
        // The take that plays shows its marks on the lane.
        assert_eq!(t.marks().iter().map(|(n, m)| (*n, m.kind)).collect::<Vec<_>>(), vec![(2, aquafire_studio_model::MarkKind::Late)]);
        // Grades are not an undo step.
        assert!(e.history.is_empty());

        let said = e.execute(Command::DismissMark { track: "Rhythm".into(), bar: 6.0, kind: None, reason: Some("laid back on purpose".into()), restore: false }, Who::You).unwrap();
        assert!(said.contains("dismissed at bar 6 (late): laid back on purpose"), "{said}");
        let t = e.song().unwrap().tracks[1].clone();
        let after = t.grade(2).unwrap();
        assert!(after.score > two.score && after.marks.iter().all(|m| m.dismissed.as_deref() == Some("laid back on purpose")), "{after:?}");
        assert!(e.execute(Command::DismissMark { track: "Rhythm".into(), bar: 2.0, kind: None, reason: None, restore: false }, Who::You).is_err());
        e.execute(Command::DismissMark { track: "Rhythm".into(), bar: 6.5, kind: None, reason: None, restore: true }, Who::You).unwrap();
        assert_eq!(e.song().unwrap().tracks[1].grade(2).unwrap().score, two.score);

        e.execute(Command::SetReference { track: "Rhythm".into(), to: None }, Who::You).unwrap();
        assert!(e.song().unwrap().tracks[1].reference.is_none() && e.history.len() == 1);
        assert!(e.execute(Command::SetReference { track: "Rhythm".into(), to: Some("Rhythm".into()) }, Who::You).is_err());
        e.execute(Command::DeleteTake { track: "Rhythm".into(), take: 2 }, Who::You).unwrap();
        assert!(e.song().unwrap().tracks[1].grade(2).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_take_plays_its_clean_guitar_through_the_tracks_tone() {
        let dir = std::env::temp_dir().join(format!("sf-reamp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("audio/gtr")).unwrap();
        let mut e = Engine::new(dir.join("album"));
        e.set_autosave(false);
        // The recorded file is silence and the clean guitar a tone, so which one plays shows.
        let n = 24_000;
        let silent = project::Audio { sample_rate: 48_000, channels: vec![vec![0.0; n], vec![0.0; n]] };
        let clean = project::Audio { sample_rate: 48_000, channels: vec![(0..n).map(|i| 0.2 * (i as f32 * 0.03).sin()).collect()] };
        project::write_wav(&dir.join("audio/gtr/take-1.wav"), &silent).unwrap();
        project::write_wav(&dir.join("audio/gtr/take-1-di.wav"), &clean).unwrap();
        let mut tone = aquafire_studio_model::tone::Tone::default();
        tone.amp.on = false;
        tone.gate.on = false;
        let take = Take { id: 1, number: 1, group: 1, file: "audio/gtr/take-1.wav".into(), di: Some("audio/gtr/take-1-di.wav".into()), start_s: 0.0, len_s: 0.5, lead_s: 0.0, tone: String::new(), tone_key: None, level_db: Some(0.0), peak_db: 0.0 };
        let mut song = empty_song();
        song.tracks = vec![Track { eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new(), id: 1, name: "Gtr".into(), role: Role::Guitar, source: Source::Recorded, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(Vec::new()), takes: vec![take], group_id: None, midi: None, tab: None, tone: Some(tone) }];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(dir.clone());
        e.takes.insert((1, 1), Arc::new(silent));
        let peak = |e: &Engine| e.takes[&(1, 1)].channels[0].iter().fold(0f32, |a, v| a.max(v.abs()));
        let wait = |e: &mut Engine, loud: bool| {
            let t0 = std::time::Instant::now();
            while (peak(e) > 0.05) != loud {
                assert!(t0.elapsed().as_secs() < 20, "the take never changed");
                e.poll();
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        e.reamp.touch(false);
        wait(&mut e, true);
        assert!(e.reamping_tracks().is_empty());
        let kept = |dir: &Path| std::fs::read_dir(dir.join("audio/gtr")).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().contains(".tone-")).count();
        assert_eq!(kept(&dir), 1);
        // A change to the tone: rendered again, and only the new sound is kept.
        e.execute(serde_json::from_str(r#"{"cmd":"track_tone","track":"Gtr"}"#).unwrap(), Who::You).unwrap();
        e.execute(serde_json::from_str(r#"{"cmd":"set_tone","path":"output_db","value":-40}"#).unwrap(), Who::You).unwrap();
        wait(&mut e, false);
        assert_eq!(kept(&dir), 1);
        // Without a tone of its own the track plays the file as recorded (silence here).
        e.execute(serde_json::from_str(r#"{"cmd":"set_tone","path":"output_db","value":0}"#).unwrap(), Who::You).unwrap();
        wait(&mut e, true);
        e.execute(serde_json::from_str(r#"{"cmd":"clear_track_tone","track":"Gtr"}"#).unwrap(), Who::You).unwrap();
        wait(&mut e, false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_changed_tone_is_heard_at_once_through_a_live_chain() {
        let dir = std::env::temp_dir().join(format!("sf-live-tone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("audio/gtr")).unwrap();
        let mut e = Engine::new(dir.join("album"));
        e.set_autosave(false);
        // The take in memory is silence and the clean guitar a tone: only the live chain sounds.
        let n = 24_000;
        let silent = project::Audio { sample_rate: 48_000, channels: vec![vec![0.0; n], vec![0.0; n]] };
        let clean = project::Audio { sample_rate: 48_000, channels: vec![(0..n).map(|i| 0.2 * (i as f32 * 0.03).sin()).collect()] };
        project::write_wav(&dir.join("audio/gtr/take-1.wav"), &silent).unwrap();
        project::write_wav(&dir.join("audio/gtr/take-1-di.wav"), &clean).unwrap();
        let mut tone = aquafire_studio_model::tone::Tone::default();
        tone.amp.on = false;
        tone.gate.on = false;
        let take = Take { id: 1, number: 1, group: 1, file: "audio/gtr/take-1.wav".into(), di: Some("audio/gtr/take-1-di.wav".into()), start_s: 0.0, len_s: 0.5, lead_s: 0.0, tone: String::new(), tone_key: None, level_db: Some(-6.0), peak_db: 0.0 };
        let mut song = empty_song();
        song.click.enabled = false;
        song.tracks = vec![Track { eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new(), id: 1, name: "Gtr".into(), role: Role::Guitar, source: Source::Recorded, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::of_take(&take)]), takes: vec![take], group_id: None, midi: None, tab: None, tone: Some(tone.clone()) }];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(dir.clone());
        e.takes.insert((1, 1), Arc::new(silent));
        // The engine's poll is not run, so nothing makes the take again: what sounds is live.
        e.publish();
        let t0 = std::time::Instant::now();
        while !e.live_tones.get(&1).is_some_and(|l| l.ready()) {
            assert!(t0.elapsed().as_secs() < 20, "the live chain was never made");
            if let Some(l) = e.live_tones.get_mut(&1) {
                l.poll();
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        e.publish();
        let state = e.render.load_full();
        assert_eq!(state.live_tones.len(), 1);
        assert_eq!(state.live_tones[0].covers, 1);
        e.transport.set_playing(true);
        let (mut l, mut r) = (vec![0.0f32; 9600], vec![0.0f32; 9600]);
        for i in (0..9600).step_by(256).take(37) {
            render::render_block(&state, &e.transport, &mut l[i..i + 256], &mut r[i..i + 256]);
        }
        // The same as making the take again offline through that tone.
        let [want, _] = tone::reamp(&dir.join("album"), &e.tone.rig, &tone, e.song.as_ref().unwrap().bpm, -6.0, &clean.channels[0], 48_000).unwrap();
        assert!(want[2000..9000].iter().any(|x| x.abs() > 0.02), "the tone made a sound");
        let master = state.master_gain;
        for i in 2000..9000 {
            assert!((l[i] - want[i] * master).abs() < 2e-3, "frame {i}: {} live, {} offline", l[i], want[i] * master);
        }
        // A setting changed now is in the very next blocks, with nothing rendered.
        let mut quiet = tone.clone();
        quiet.output_db = -60.0;
        let mut song = (**e.song.as_ref().unwrap()).clone();
        song.tracks[0].tone = Some(quiet);
        e.song = Some(Arc::new(song));
        e.publish();
        let state = e.render.load_full();
        let (mut l2, mut r2) = (vec![0.0f32; 4096], vec![0.0f32; 4096]);
        for i in (0..4096).step_by(256) {
            render::render_block(&state, &e.transport, &mut l2[i..i + 256], &mut r2[i..i + 256]);
        }
        assert!(l2[2048..].iter().all(|x| x.abs() < 0.002), "the new level is heard: {}", l2[3000]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn each_track_keeps_its_own_tone() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        let mut song = empty_song();
        let tr = |id: u32, name: &str, source| Track { id, name: name.into(), role: Role::Guitar, source, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(Vec::new()), takes: vec![], group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() };
        song.tracks = vec![tr(0, "Stem", Source::Stem), tr(1, "Rhythm L", Source::Recorded), tr(2, "Rhythm R", Source::Recorded)];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(std::env::temp_dir());
        let run = |e: &mut Engine, json: &str| e.execute(serde_json::from_str(json).unwrap(), Who::You);
        let shared = e.tone.tone.clone();
        assert!(run(&mut e, r#"{"cmd":"track_tone","track":"Stem"}"#).is_err());
        // Following a track changes nothing until a setting is touched.
        run(&mut e, r#"{"cmd":"track_tone","track":"Rhythm L"}"#).unwrap();
        assert_eq!(e.tone_track(), Some((1, false)));
        run(&mut e, r#"{"cmd":"set_tone","path":"spread.on","value":true}"#).unwrap();
        run(&mut e, r#"{"cmd":"set_tone","path":"spread.width","value":0.9}"#).unwrap();
        assert_eq!(e.tone_track(), Some((1, true)));
        // The other track still has the shared tone, and gets its own change.
        run(&mut e, r#"{"cmd":"track_tone","track":"Rhythm R"}"#).unwrap();
        assert_eq!(e.tone.tone, shared);
        run(&mut e, r#"{"cmd":"set_tone","path":"spread.width","value":0.2}"#).unwrap();
        let width = |e: &Engine, id| e.song().unwrap().track(id).unwrap().tone.as_ref().map(|t| (t.spread.on, t.spread.width));
        assert_eq!(width(&e, 1), Some((true, 0.9)));
        assert_eq!(width(&e, 2), Some((shared.spread.on, 0.2)));
        // Back on the first: its sound is in use again. Arming follows too.
        run(&mut e, r#"{"cmd":"arm","track":"Rhythm L"}"#).unwrap();
        assert!(e.tone.tone.spread.on && e.tone.tone.spread.width == 0.9);
        // An undo of something else leaves the tones alone.
        run(&mut e, r#"{"cmd":"move_track","track":"Rhythm R","before":"Rhythm L"}"#).unwrap();
        e.undo().unwrap();
        assert_eq!(width(&e, 1), Some((true, 0.9)));
        // Dropping it: the shared tone again, there and in use.
        run(&mut e, r#"{"cmd":"clear_track_tone","track":"Rhythm L"}"#).unwrap();
        assert_eq!(e.tone_track(), Some((1, false)));
        assert_eq!(e.tone.tone, shared);
        run(&mut e, r#"{"cmd":"track_tone","track":null}"#).unwrap();
        assert_eq!(e.tone_track(), None);
    }

    #[test]
    fn a_vocal_track_records_an_input_as_it_is() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        e.song = Some(Arc::new(empty_song()));
        e.song_dir = Some(std::env::temp_dir());
        let run = |e: &mut Engine, json: &str| e.execute(serde_json::from_str(json).unwrap(), Who::You);
        run(&mut e, r#"{"cmd":"add_track","name":"Voice","kind":"vocal"}"#).unwrap();
        run(&mut e, r#"{"cmd":"add_track","name":"Solo","kind":"guitar"}"#).unwrap();
        let tr = |e: &Engine, name: &str| e.song().unwrap().tracks.iter().find(|t| t.name == name).unwrap().clone();
        // A vocal track is on input 2 with no tone; arming it makes that the input heard.
        assert_eq!(tr(&e, "Voice").line_in, Some(2));
        assert!(!tr(&e, "Voice").takes_a_tone() && tr(&e, "Solo").takes_a_tone());
        assert_eq!(e.transport.line_in(), 0);
        run(&mut e, r#"{"cmd":"arm","track":"Voice"}"#).unwrap();
        assert_eq!(e.transport.line_in(), 2);
        run(&mut e, r#"{"cmd":"set_track_input","track":"Voice","input":1}"#).unwrap();
        assert_eq!(e.transport.line_in(), 1);
        // A guitar track armed: the guitar input through the tone again.
        run(&mut e, r#"{"cmd":"arm","track":"Solo"}"#).unwrap();
        assert_eq!(e.transport.line_in(), 0);
        run(&mut e, r#"{"cmd":"set_track_input","track":"Voice","input":null}"#).unwrap();
        assert!(tr(&e, "Voice").line_in.is_none() && tr(&e, "Voice").takes_a_tone());
        assert!(run(&mut e, r#"{"cmd":"set_track_input","track":"Voice","input":9}"#).is_err());
    }

    #[test]
    fn a_group_has_a_stack_its_tracks_play_through() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        let mut song = empty_song();
        let tr = |id: u32, name: &str, pan: f32| Track { id, name: name.into(), role: Role::Guitar, source: Source::Recorded, file: PathBuf::new(), gain_db: 0.0, pan, mute: false, solo: false, clips: Some(Vec::new()), takes: vec![], group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() };
        song.tracks = vec![tr(1, "Gtr L", -0.6), tr(2, "Gtr R", 0.6), tr(3, "Lead", 0.0)];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(std::env::temp_dir());
        let run = |e: &mut Engine, json: &str| e.execute(serde_json::from_str(json).unwrap(), Who::You);
        let tr = |e: &Engine, id: u32| e.song().unwrap().track(id).unwrap().clone();
        let stack = |e: &Engine| e.song().unwrap().groups[0].stack.clone().unwrap();
        run(&mut e, r#"{"cmd":"group_tracks","tracks":["Gtr L","Gtr R"],"group":"Guitars"}"#).unwrap();
        run(&mut e, r#"{"cmd":"set_tape","track":"Gtr L","on":true,"drive":0.7}"#).unwrap();
        run(&mut e, r#"{"cmd":"set_tape","track":"Gtr R","on":true,"drive":0.2}"#).unwrap();
        run(&mut e, r#"{"cmd":"track_tone","track":"Gtr R"}"#).unwrap();
        run(&mut e, r#"{"cmd":"set_tone","path":"spread.width","value":0.2}"#).unwrap();
        // The stack moves up from the first track: no track keeps tape, EQ, compressor or tone.
        run(&mut e, r#"{"cmd":"group_stack","group":"Guitars"}"#).unwrap();
        assert!(stack(&e).tape.on && stack(&e).tape.drive == 0.7);
        for id in [1, 2] {
            assert!(!tr(&e, id).has_own_effects() && tr(&e, id).tone.is_none());
        }
        let song = e.song().unwrap().clone();
        let chain = eq::Chain::of(&song, 1).unwrap();
        assert!(chain.group.as_ref().is_some_and(|g| g.tape.on) && !chain.tape.on);
        // The group's name edits its stack; a tone change on either track is the group's.
        run(&mut e, r#"{"cmd":"set_compressor","track":"Guitars","on":true,"ratio":3}"#).unwrap();
        run(&mut e, r#"{"cmd":"set_tone","path":"spread.width","value":0.4}"#).unwrap();
        assert!(stack(&e).comp.on && stack(&e).tone.as_ref().is_some_and(|t| t.spread.width == 0.4));
        assert!(tr(&e, 1).tone.is_none() && tr(&e, 2).tone.is_none());
        let song = e.song().unwrap().clone();
        assert_eq!(song.tone_of(song.track(1).unwrap()).map(|t| t.spread.width), Some(0.4));
        // A track takes its own copy of the group's tone: changes then stay on that track.
        run(&mut e, r#"{"cmd":"own_tone","track":"Gtr R"}"#).unwrap();
        run(&mut e, r#"{"cmd":"set_tone","path":"spread.width","value":0.1}"#).unwrap();
        assert_eq!(tr(&e, 2).tone.as_ref().map(|t| t.spread.width), Some(0.1));
        assert!(tr(&e, 1).tone.is_none() && stack(&e).tone.as_ref().is_some_and(|t| t.spread.width == 0.4));
        assert!(run(&mut e, r#"{"cmd":"own_tone","track":"Gtr R"}"#).is_err());
        // It lasts through other changes, and goes back to the group's tone when dropped.
        run(&mut e, r#"{"cmd":"set_gain","track":"Gtr L","db":-1}"#).unwrap();
        run(&mut e, r#"{"cmd":"set_gain","track":"Gtr L","db":0}"#).unwrap();
        assert!(tr(&e, 2).tone.is_some());
        let said = run(&mut e, r#"{"cmd":"clear_track_tone","track":"Gtr R"}"#).unwrap();
        assert!(said.contains("group Guitars"), "{said}");
        assert!(tr(&e, 2).tone.is_none() && e.tone.tone.spread.width == 0.4);
        // Level and pan stay each track's.
        run(&mut e, r#"{"cmd":"set_gain","track":"Gtr R","db":-3}"#).unwrap();
        let (l, r) = (tr(&e, 1), tr(&e, 2));
        assert_eq!((l.pan, r.pan, l.gain_db, r.gain_db), (-0.6, 0.6, 0.0, -3.0));
        // A track's own stack runs after the group's, and a second tape machine is named.
        let said = run(&mut e, r#"{"cmd":"set_tape","track":"Gtr R","on":true,"drive":0.3}"#).unwrap();
        assert!(tr(&e, 2).tape.on, "{said}");
        assert!(e.song().unwrap().stack_warnings().iter().any(|(id, w)| *id == 2 && w.contains("two tape machines")));
        // The same stack again on a track is refused: it would run twice.
        run(&mut e, r#"{"cmd":"clear_stack","track":"Gtr R"}"#).unwrap();
        let no = run(&mut e, r#"{"cmd":"copy_stack","from":"Guitars","to":"Gtr R"}"#).unwrap_err().to_string();
        assert!(no.contains("twice"), "{no}");
        assert!(!tr(&e, 2).has_own_effects());
        // A copy to a track outside is that track's own.
        run(&mut e, r#"{"cmd":"copy_stack","from":"Guitars","to":"Lead"}"#).unwrap();
        assert!(tr(&e, 3).tape.on && tr(&e, 3).strip.comp.on && tr(&e, 3).tone.as_ref().is_some_and(|t| t.spread.width == 0.4));
        // Joining with that same stack drops the track's own; leaving gives it a copy back.
        run(&mut e, r#"{"cmd":"group_tracks","tracks":["Lead"],"group":"Guitars"}"#).unwrap();
        assert!(!tr(&e, 3).has_own_effects() && tr(&e, 3).tone.is_none());
        run(&mut e, r#"{"cmd":"ungroup_tracks","tracks":["Lead"]}"#).unwrap();
        assert!(tr(&e, 3).tape.on && tr(&e, 3).tone.is_some());
        // Off: each track has its copy and can differ again.
        run(&mut e, r#"{"cmd":"group_stack","group":"Guitars","on":false}"#).unwrap();
        assert!(e.song().unwrap().groups[0].stack.is_none());
        run(&mut e, r#"{"cmd":"set_tape","track":"Gtr L","on":false}"#).unwrap();
        assert!(tr(&e, 2).tape.on && !tr(&e, 1).tape.on && tr(&e, 2).tone.is_some());
    }

    #[test]
    fn an_older_song_with_one_sound_for_a_group_gets_a_group_stack() {
        let mut song = empty_song();
        let tr = |id: u32, name: &str| Track { id, name: name.into(), role: Role::Guitar, source: Source::Recorded, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(Vec::new()), takes: vec![], group_id: Some(1), midi: None, tab: None, tone: None, eq: Default::default(), tape: aquafire_studio_model::Tape { on: true, ..Default::default() }, strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() };
        song.tracks = vec![tr(1, "Gtr L"), tr(2, "Gtr R")];
        let mut v = serde_json::to_value(&song).unwrap();
        v["groups"] = serde_json::json!([{ "id": 1, "name": "Guitars", "shared": true }]);
        let dir = std::env::temp_dir().join(format!("aquafire-studio-shared-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(aquafire_studio_model::SONG_FILE), v.to_string()).unwrap();
        let song = Song::load(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(song.groups[0].stack.as_ref().is_some_and(|s| s.tape.on));
        assert!(song.tracks.iter().all(|t| !t.has_own_effects()));
        assert!(!serde_json::to_string(&song).unwrap().contains("shared"));
    }

    #[test]
    fn a_track_moves_without_touching_groups() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        let mut song = empty_song();
        let tr = |id: u32, name: &str| Track { id, name: name.into(), role: Role::Guitar, source: Source::Stem, file: PathBuf::new(), gain_db: 0.0, pan: 0.0, mute: false, solo: false, clips: Some(vec![Clip::whole(1.0)]), takes: vec![], group_id: None, midi: None, tab: None, tone: None, eq: Default::default(), tape: Default::default(), strip: Default::default(), reference: None, line_in: None, harmony: None, tune: None, grades: Vec::new(), dismissed: Vec::new() };
        song.tracks = vec![tr(0, "Drums"), tr(1, "Gtr L"), tr(2, "Gtr R"), tr(3, "Bass"), tr(4, "Vox")];
        e.song = Some(Arc::new(song));
        e.song_dir = Some(std::env::temp_dir());
        for id in 0..5 {
            e.audio.insert(id, Arc::new(project::Audio { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] }));
        }
        let order = |e: &Engine| e.song().unwrap().tracks.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        let mv = |e: &mut Engine, json: &str| e.execute(serde_json::from_str(json).unwrap(), Who::You);
        mv(&mut e, r#"{"cmd":"move_track","track":"Vox","before":"Drums"}"#).unwrap();
        assert_eq!(order(&e), ["Vox", "Drums", "Gtr L", "Gtr R", "Bass"]);
        assert!(e.song().unwrap().groups.is_empty(), "no group is made");
        mv(&mut e, r#"{"cmd":"move_track","track":"Vox"}"#).unwrap();
        assert_eq!(order(&e), ["Drums", "Gtr L", "Gtr R", "Bass", "Vox"]);
        assert!(mv(&mut e, r#"{"cmd":"move_track","track":"Vox"}"#).is_err(), "already there");
        e.execute(Command::GroupTracks { tracks: vec!["Gtr L".into(), "Gtr R".into()], group: "Guitars".into() }, Who::You).unwrap();
        // An ungrouped track never lands inside a group: it goes in front of it.
        mv(&mut e, r#"{"cmd":"move_track","track":"Vox","before":"Gtr R"}"#).unwrap();
        assert_eq!(order(&e), ["Drums", "Vox", "Gtr L", "Gtr R", "Bass"]);
        assert_eq!(e.song().unwrap().tracks[1].group_id, None);
        // A grouped track changes place inside its group only.
        mv(&mut e, r#"{"cmd":"move_track","track":"Gtr R","before":"Drums"}"#).unwrap();
        assert_eq!(order(&e), ["Drums", "Vox", "Gtr R", "Gtr L", "Bass"]);
        assert!(e.song().unwrap().tracks[2].group_id.is_some() && e.song().unwrap().tracks[3].group_id.is_some());
        e.undo().unwrap();
        assert_eq!(order(&e), ["Drums", "Vox", "Gtr L", "Gtr R", "Bass"]);
    }

    #[test]
    fn several_sections_loop_as_one_run_in_song_order() {
        let sec = |n: &str, a: f64, z: f64| Section { name: n.into(), start_bar: a, end_bar: z, note: String::new() };
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
        e.set_autosave(false);
        e.song = Some(Arc::new(Song {
            name: "T".into(),
            album: "A".into(),
            sample_rate: 48_000,
            length_s: 200.0,
            bpm: 120.0,
            beats_per_bar: 4,
            bar1_offset_s: 0.0,
            sync_mode: SyncMode::FixedTempo,
            sync: None,
            tracks: vec![],
            sections: vec![sec("Intro", 1.0, 5.0), sec("Verse", 5.0, 13.0), sec("Chorus", 13.0, 21.0)],
            imported_from: None,
            click: Default::default(),
            notes: vec![],
            master_db: -6.0,
            master: Default::default(),
            practice: Default::default(),
            groups: Vec::new(),
            tempo_sections: Vec::new(),
            reverb: Default::default(),
        }));
        let run = |e: &mut Engine, json: &str| e.execute(serde_json::from_str(json).unwrap(), Who::You);
        // Backwards is the same loop, and the section between is inside it.
        run(&mut e, r#"{"cmd":"loop_section","name":"chorus","to":"Intro"}"#).unwrap();
        assert_eq!(e.loop_bars(), Some((1.0, 21.0)));
        run(&mut e, r#"{"cmd":"loop_section","name":"Verse","to":"Chorus"}"#).unwrap();
        assert_eq!(e.loop_bars(), Some((5.0, 21.0)));
        run(&mut e, r#"{"cmd":"loop_section","name":"Verse"}"#).unwrap();
        assert_eq!(e.loop_bars(), Some((5.0, 13.0)));
        assert!(run(&mut e, r#"{"cmd":"loop_section","name":"Verse","to":"Bridge"}"#).is_err());
        assert_eq!(e.loop_bars(), Some((5.0, 13.0)));
    }

    #[test]
    fn a_tab_is_written_replaced_by_range_checked_and_undone() {
        let mut e = Engine::new(std::env::temp_dir().join("aquafire-studio-no-album"));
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
            master: Default::default(),
            practice: Default::default(),
            groups: Vec::new(),
            tempo_sections: Vec::new(),
            reverb: Default::default(),
        }));
        e.song_dir = Some(std::env::temp_dir());
        e.execute(Command::AddTrack { name: "Gtr".into(), kind: None }, Who::You).unwrap();
        use aquafire_studio_model::{TabChord, TabNote, TabPart};
        let note = |bar: f64, string: u8, fret: u8| TabNote { bar, string, fret, beats: 0.5, how: String::new() };
        let part = |notes: Vec<TabNote>| Some(vec![TabPart { name: "Rhythm".into(), notes }]);
        let chord = |bar: f64, name: &str| TabChord { bar, name: name.into() };
        let set = |chords, parts, from_bar, to_bar| Command::SetTab { track: "Gtr".into(), key: Some("C major".into()), tuning: None, capo: None, summary: None, chords, parts, from_bar, to_bar };
        let m = e.execute(set(Some(vec![chord(1.0, "C"), chord(2.0, "G"), chord(3.0, "F")]), part(vec![note(1.0, 5, 3), note(2.0, 6, 3), note(3.0, 6, 1)]), None, None), Who::Ai).unwrap();
        assert!(m.contains("3 chords") && m.contains("3 notes"), "{m}");
        let tab = |e: &Engine| e.song().unwrap().tracks[0].tab.clone().unwrap();
        assert_eq!(tab(&e).pitch(&tab(&e).parts[0].notes[0]), Some(48), "string 5 fret 3 is C3 in standard tuning");
        // Bar 2 alone is rewritten; bars 1 and 3 stay.
        e.execute(set(Some(vec![chord(2.0, "Am")]), part(vec![note(2.0, 5, 0), note(2.5, 4, 2)]), Some(2.0), Some(3.0)), Who::Ai).unwrap();
        let t = tab(&e);
        assert_eq!(t.chord_line(1, 4), "C | Am | F");
        assert_eq!(t.parts[0].notes.iter().map(|n| (n.bar, n.string, n.fret)).collect::<Vec<_>>(), [(1.0, 5, 3), (2.0, 5, 0), (2.5, 4, 2), (3.0, 6, 1)]);
        // Outside the range, off the neck, off the strings: refused, nothing changed.
        assert!(e.execute(set(None, part(vec![note(5.0, 5, 0)]), Some(2.0), Some(3.0)), Who::Ai).is_err());
        assert!(e.execute(set(None, part(vec![note(1.0, 7, 0)]), None, None), Who::Ai).is_err());
        assert!(e.execute(set(None, part(vec![note(1.0, 1, 30)]), None, None), Who::Ai).is_err());
        assert_eq!(tab(&e), t);
        e.undo();
        assert_eq!(tab(&e).chord_line(1, 4), "C | G | F");
        e.execute(Command::ClearTab { track: "Gtr".into() }, Who::You).unwrap();
        assert!(e.song().unwrap().tracks[0].tab.is_none());
        e.undo();
        assert!(e.song().unwrap().tracks[0].tab.is_some());
    }

    #[test]
    fn bars_print_without_float_noise() {
        assert_eq!(fmt_bar(33.0), "33");
        assert_eq!(fmt_bar(33.5), "33.5");
        assert_eq!(fmt_bar(32.999_999_9), "33");
    }
}

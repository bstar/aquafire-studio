//! The Aquafire Studio window, built to docs/design/BASELINE.md (LG SDQHD geometry).
//!
//! ```text
//! ┌ toolbar 76 ─ transport · bar.beat · tempo · click/repeat/tuner · song · settings ─┐
//! ├ command bar 76 ─ ✦ Tell Aquafire Studio what you want…  · suggestions ─────────────────┤
//! │ song area (1028)                         │ inspector (rest)                       │
//! │  section map 278 │ one column per track  │  cards for the current mode            │
//! ├ status bar 28 ─ device · rate · buffer · snap · click · assistant ────────────────┤
//! ```
//!
//! Threads: the UI thread draws and runs quick commands; imports, analysis and assistant
//! requests run on worker threads that lock the engine. The audio thread only reads the
//! engine's lock-free render snapshot and transport.
// The control API's state is one large `json!` block.
#![recursion_limit = "256"]

mod bounce;
mod chat;
mod ctl;
mod drums;
mod eq;
mod fl;
mod fonts;
mod hw;
mod inspector;
mod keys;
mod kit;
mod lanes;
mod master;
mod producer;
mod phones;
mod profiles;
mod stack;
mod stage;
mod strip;
mod record;
mod pitch;
mod roll;
mod songs;
mod t3k;
mod tab;
mod theme;
mod tone;
mod track;
mod knobs;
mod tape;
mod tuner;
mod update;
mod widgets;

use eframe::egui::{self, CornerRadius, Key, Pos2, Rect, RichText, Stroke, Vec2};
use aquafire_studio_engine::{Command, Engine, Who, render::Transport};
use aquafire_studio_model::Song;
use aquafire_studio_project::{self as project, StemZip};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use theme::Theme;

const TITLE_H: f32 = 76.0;
/// Height of the row everything in the title bar is centred in.
const HEADER_ROW_H: f32 = 48.0;
const STATUS_H: f32 = 28.0;
const SONG_W: f32 = 1028.0;
/// Limits for dragging the divider: the song area keeps the section map plus a track or so,
/// the inspector keeps enough room for its cards.
const SONG_W_MIN: f32 = 420.0;
const INSPECTOR_W_MIN: f32 = 380.0;
const DIVIDER_HIT_W: f32 = 14.0;
/// Padding inside the inspector column; also the gap between the lanes and the status bar.
const INSPECTOR_PAD: f32 = 10.0;
/// Between cards in the column.
// Cards are one item spacing (8) apart; this adds to it.
pub(crate) const CARD_GAP: f32 = 0.0;
/// Default period requested from PipeWire: 128 frames (2.67 ms, about 6.2 ms round trip).
/// It is clean only with `api.alsa.auto-link = false` on the Scarlett's pro-audio nodes
/// (~/.config/wireplumber/wireplumber.conf.d/60-scarlett-pro-audio.conf). With PipeWire's
/// stock auto-link, the loopback test glitches 30–75 times per 10 s below 512 frames
/// (measured 2026-11-21).
const DEFAULT_FRAMES: u32 = 128;
/// Playback's buffer: latency doesn't matter there, headroom does.
const DEFAULT_PLAY_FRAMES: u32 = 512;
const BUFFER_CHOICES: [u32; 5] = [64, 128, 256, 512, 1024];

/// Edits the Clip card and the hotkeys run on the selection.
pub(crate) enum ClipOp {
    SplitAtPlayhead,
    /// Cut out a range, or delete a clip.
    Remove,
    ToggleMute,
    Exec(Command),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Arrange,
    Practice,
    Tone,
    Record,
    Mix,
    /// The assistant's conversation, and nothing else.
    Chat,
}

/// The mode tabs at the top of the right-hand column.
const TABS_H: f32 = 30.0;
const TABS_GAP: f32 = 8.0;

/// Each tab has one job, and a card shows in one tab only: Sound is what the picked track sounds
/// like, Arrange what is played and when, Practice learning the part, Record getting a take down,
/// Mix how loud and where, Producer the assistant and its grades.
const MODES: [(&str, Mode); 6] = [
    // The picked track's sound: a guitar's tone, a drum track's kit. Still "tone" to the CLI.
    ("Sound", Mode::Tone),
    ("Arrange", Mode::Arrange),
    ("Practice", Mode::Practice),
    ("Record", Mode::Record),
    ("Mix", Mode::Mix),
    ("Producer", Mode::Chat),
];
/// What the app says it is busy with while takes are graded.
const GRADING: &str = "Grading…";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct Saved {
    last_song: Option<PathBuf>,
    scale: Option<f32>,
    /// Audio buffer in frames for Record and Tone mode (low latency for playing in).
    buffer: Option<u32>,
    /// Audio buffer in frames everywhere else (headroom for playback).
    play_buffer: Option<u32>,
    /// The playback device chosen in the title bar (JACK client name); `None`: the Scarlett.
    #[serde(default)]
    output: Option<String>,
    /// App (listening) volume in dB.
    volume_db: Option<f32>,
    /// The assistant's model (an id from `aquafire_studio_ai::MODELS`); `None`: the default.
    #[serde(default)]
    ai_model: Option<String>,
    /// Repeat: a song that reaches its end plays again from the beginning.
    #[serde(default)]
    repeat: bool,
    /// Width of the song area, set by dragging the divider (logical px).
    song_w: Option<f32>,
    /// What dragged section borders and splits snap to (default: the beat).
    #[serde(default)]
    snap: aquafire_studio_model::Snap,
    /// Cards folded or opened by hand, by title (lower case); the rest are as they start.
    #[serde(default)]
    folds: widgets::Folds,
}

/// `s` cut to `n` characters, with an ellipsis when cut.
pub(crate) fn short_label(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n - 1).collect::<String>()) }
}

fn saved_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(".config")
        });
    base.join("aquafire-studio").join("state.json")
}

impl Saved {
    fn load() -> Saved {
        std::fs::read_to_string(saved_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    fn store(&self) {
        let p = saved_path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, serde_json::to_string_pretty(self).unwrap_or_default());
    }
}

/// What the UI copies out of the engine when it is free.
#[derive(Default)]
struct Snapshot {
    song: Option<Arc<Song>>,
    /// The track whose tone is in use, and whether it has its own settings yet.
    tone_track: Option<(u32, bool)>,
    /// Tracks whose takes are being played through a changed tone.
    retoning: Vec<u32>,
    /// Tracks playing through a changed tone or kit mix live (the engine's `live_tracks`).
    live: Vec<u32>,
    song_dir: Option<PathBuf>,
    notes: Vec<String>,
    history: Vec<(Who, String)>,
    loop_bars: Option<(f64, f64)>,
    /// Practice A/B: hearing the part at its mix level.
    comparing: bool,
    tone: ToneSnap,
    /// Record: the armed track, the track being recorded, the take being written, a Listen.
    armed: Option<u32>,
    recording: Option<u32>,
    live_take: Option<u32>,
    auditioning: Option<(u32, u32)>,
}

/// The + Track popover: the kind (0 guitar, 1 bass, 2 vocal) and the name typed so far.
struct AddTrackForm {
    kind: usize,
    name: String,
}

const TRACK_KINDS: [(&str, &str); 6] = [("Guitar", "guitar"), ("Bass", "bass"), ("Vocal", "vocal"), ("Drums", "drums"), ("Organ", "keys"), ("Synth", "synth")];

/// A name for a new track of this kind that the song doesn't use yet.
fn free_track_name(song: Option<&Song>, kind: usize) -> String {
    let taken = |n: &str| song.is_some_and(|s| s.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(n)));
    let base: &[&str] = match kind {
        0 => &["Rhythm L", "Rhythm R", "Lead"],
        1 => &["Bass"],
        2 => &["Vocal"],
        3 => &["Drums", "Kit"],
        4 => &["Organ"],
        _ => &["Synth", "Pad"],
    };
    if let Some(n) = base.iter().find(|n| !taken(n)) {
        return n.to_string();
    }
    let stem = TRACK_KINDS[kind.min(TRACK_KINDS.len() - 1)].0;
    (2..).map(|k| format!("{stem} {k}")).find(|n| !taken(n)).unwrap()
}

/// The guitar rig as the Tone mode shows it.
#[derive(Default)]
struct ToneSnap {
    tone: aquafire_studio_model::tone::Tone,
    rig: aquafire_studio_model::tone::Rig,
    amp: Option<aquafire_studio_devices::CaptureInfo>,
    pedal: Option<aquafire_studio_devices::CaptureInfo>,
    problems: Vec<String>,
    album: PathBuf,
}

/// Every assistant exchange is appended here, so it can be read back or pointed to later.
pub fn ai_log_path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join(".local/state")
        });
    base.join("aquafire-studio").join("ai-log.md")
}

fn log_exchange(text: &str, song: Option<&str>) {
    use std::io::Write;
    let when = jiff::ZonedDateTime::now()
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string();
    let mut entry = format!(
        "## {when} · {}

{}",
        song.unwrap_or("no song open"),
        text
    );
    entry.push('\n');
    let path = ai_log_path();
    let r = std::fs::create_dir_all(path.parent().unwrap())
        .and_then(|_| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
        })
        .and_then(|mut f| f.write_all(entry.as_bytes()));
    if let Err(e) = r {
        log::warn!("could not write {}: {e}", path.display());
    }
}

/// Puts text on the system clipboard. On Wayland this goes through `wl-copy`, which keeps the
/// text available after Aquafire Studio closes; egui's own clipboard is the fallback.
/// Opens a web page in the default browser.
fn open_url(url: &str) {
    if url.starts_with("https://") {
        let _ = std::process::Command::new("xdg-open").arg(url).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
    }
}

fn copy_to_clipboard(ctx: &egui::Context, text: String) {
    use std::io::Write;
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let child = std::process::Command::new("wl-copy")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        match child {
            Ok(mut c) => {
                let ok = c
                    .stdin
                    .take()
                    .map(|mut i| i.write_all(text.as_bytes()).is_ok())
                    .unwrap_or(false);
                // wl-copy forks to serve the clipboard; reap the parent off the UI thread.
                std::thread::spawn(move || c.wait());
                if ok {
                    log::info!(
                        "copied {} chars to the clipboard (wl-copy)",
                        text.chars().count()
                    );
                    return;
                }
                log::warn!("wl-copy did not take the text; using egui's clipboard");
            }
            Err(e) => log::warn!("wl-copy failed to start ({e}); using egui's clipboard"),
        }
    }
    ctx.copy_text(text);
}

/// Waveform peaks per track id.
type PeakMap = HashMap<u32, Arc<Vec<f32>>>;

enum Done {
    /// An app command from the control socket (`aquafire-studio-cli ctl`, the assistant), run on the
    /// UI thread; the result goes back on the channel.
    App(serde_json::Value, Sender<Result<serde_json::Value, String>>),
    /// The control socket asks what the app shows (`app_state`).
    AppState(Sender<Result<serde_json::Value, String>>),
    /// Results of a batch of commands; `peaks` is set when a different song was loaded.
    /// `from_ai` marks the assistant's batch (its results go on the reply card).
    Commands {
        results: Vec<Result<String, String>>,
        peaks: Option<(PathBuf, PeakMap)>,
        from_ai: bool,
    },
    /// The one-shot (Codex) assistant's reply.
    Ai(Result<aquafire_studio_ai::Reply, String>),
    /// Something the chat assistant did, as it happens.
    ChatEvent(aquafire_studio_ai::chat::Event),
    /// The chat assistant's turn ended.
    ChatEnded(Result<aquafire_studio_ai::chat::Finished, String>),
    /// The assistant opened or imported a song through the control socket.
    Remote { peaks: Option<(PathBuf, PeakMap)> },
    /// The album's tones, captures and IRs, read on a worker.
    ToneLibrary(aquafire_studio_engine::tone::Library),
    /// TONE3000: the sign-in code to show (or why there isn't one).
    T3kCode(Result<(String, String), String>),
    /// TONE3000: sign-in finished.
    T3kSignedIn(Result<(), String>),
    /// TONE3000: a page of search results.
    T3kPage(t3k3::Search, Result<t3k3::Page, String>),
    /// TONE3000: a pack finished downloading.
    T3kGot(String, Result<t3k3::Got, String>),
    /// The bounce folder chooser closed (with a folder, or cancelled); bounce next if asked.
    BounceFolder(Result<Option<PathBuf>, String>, bool),
    /// A bounce finished.
    Bounced(Result<aquafire_studio_engine::bounce::Report, String>),
}

use aquafire_studio_project::tone3000 as t3k3;

/// Mix mode's Bounce card: the album's settings, and the bounce running now or last done.
#[derive(Default)]
struct Bouncing {
    /// Loaded from the album's bounce.json the first time the card is drawn.
    opts: Option<aquafire_studio_engine::bounce::Options>,
    progress: Arc<std::sync::atomic::AtomicU32>,
    running: bool,
    choosing: bool,
    last: Option<Result<aquafire_studio_engine::bounce::Report, String>>,
    /// A track bounce waiting for the folder to be chosen.
    then_track: Option<u32>,
}

/// The TONE3000 tab's app-side state.
#[derive(Default)]
struct T3k {
    signed_in: bool,
    signing: Option<(String, String)>,
    page: Option<t3k3::Page>,
    shown: Option<t3k3::Search>,
    searching: bool,
    error: Option<String>,
    have: HashMap<u64, (usize, usize)>,
    /// The download running now: tone id, files done, files to get (written by the worker).
    downloading: Arc<Mutex<Option<(u64, usize, usize)>>>,
}

/// Waveforms for every track of the open song.
fn song_peaks(e: &Engine) -> Option<(PathBuf, PeakMap)> {
    let dir = e.song_dir()?.to_path_buf();
    let mut m = HashMap::new();
    if let Some(s) = e.song() {
        for tr in &s.tracks {
            if let Some(a) = e.audio(tr.id) {
                m.insert(tr.id, Arc::new(lanes::peaks(a)));
            }
        }
    }
    Some((dir, m))
}

/// This program's own path (the assistant's CLI starts `aquafire-studio mcp` from it), even after a
/// rebuild replaced the file.
fn self_exe() -> PathBuf {
    let p = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("aquafire-studio"));
    let s = p.display().to_string();
    s.strip_suffix(" (deleted)").map(PathBuf::from).unwrap_or(p)
}

pub struct App {
    /// The buffer last asked of PipeWire, and when (it answers a moment later).
    buffer_asked: Option<(u32, Instant)>,
    engine: Arc<Mutex<Engine>>,
    transport: Arc<Transport>,
    _profile: aquafire_studio_audio::ProfileGuard,
    audio: aquafire_studio_audio::Audio,
    snap: Snapshot,
    /// What the engine is still loading (drum kits, a drum part rendering ahead).
    loading: aquafire_studio_engine::Loading,
    /// Drum tracks rendering ahead: track, how far through the song (0–1), and when it
    /// finished (the lane's tint then fades out).
    rendering: Vec<(u32, f32, Option<Instant>)>,
    /// Kit A/B is on (the kits play untouched).
    kit_untouched: bool,
    /// The one change the kits play without right now (held in the Kit view), if any.
    kit_without: Option<String>,
    /// What the Kit view's COMPARE bar shows, for the picked drum track.
    kit_cmp: kit::Compare,
    /// The Kit view showed last frame (leaving it ends Focus).
    kit_was_showing: bool,
    /// The tab the Kit view was opened from, to go back to.
    kit_back: Option<Mode>,
    /// The remote control changed the folded cards: hand the list to the cards again.
    folds_set: bool,
    peaks: HashMap<u32, Arc<Vec<f32>>>,
    peaks_for: Option<PathBuf>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    busy: Option<String>,
    mode: Mode,
    ai: aquafire_studio_ai::Settings,
    /// The open song's conversation with the assistant, and the song it belongs to.
    chat: chat::Chat,
    /// The tab to go back to when the Chat tab is hidden.
    chat_back: Mode,
    chat_for: Option<PathBuf>,
    chat_input: String,
    /// Requests sent while the assistant was working: asked one after another as it finishes.
    chat_queue: std::collections::VecDeque<String>,
    /// Set while the assistant works; storing true stops it.
    chat_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The control socket the assistant's tools reach the engine through.
    control: Option<aquafire_studio_control::Server>,
    /// What the control socket knows about the app (refreshed before each request).
    extra: Arc<Mutex<aquafire_studio_control::Extra>>,
    /// The selected clip or range in the lanes.
    selection: Option<lanes::Selection>,
    /// Range edits apply to every track.
    range_all_tracks: bool,
    error: Option<(String, Instant)>,
    theme: Theme,
    /// Where the plugins (Tone workbench, Kit view) were drawn this frame.
    zips: Vec<Vec<StemZip>>,
    album_songs: Vec<PathBuf>,
    /// The albums and their songs in order, and what the Songs panel shows of each song.
    albums: project::albums::Library,
    song_infos: std::collections::HashMap<String, project::albums::SongInfo>,
    songs: songs::State,
    show_import: bool,
    saved: Saved,
    scale: f32,
    /// Lets worker threads wake the UI when they finish.
    repaint: Arc<Mutex<Option<egui::Context>>>,
    /// Output meter with a short decay.
    meter_peak: f32,
    /// Watches the release binary; restarts into a new build when idle.
    updater: update::Watcher,
    last_input: Instant,
    /// State carried over from the process this one replaced, applied once the song is open.
    resume: Option<update::Resume>,
    /// When this process took over from an older build (for the status bar).
    updated_at: Option<Instant>,
    /// The guitar input's level meters (read without the engine lock).
    meters: Arc<aquafire_studio_devices::Meters>,
    tone_ui: tone::State,
    library: Option<aquafire_studio_engine::tone::Library>,
    scanning: bool,
    t3k: T3k,
    bouncing: Bouncing,
    /// The track picked in the lane headers (its card leads the inspector).
    selected_track: Option<u32>,
    producer: producer::State,
    /// The selected track's volume line is edited in its lane.
    rides_edit: bool,
    /// The notes played so far in the MIDI take being recorded.
    rec_notes: Vec<aquafire_studio_model::Note>,
    /// The picked track as the engine was last told (the MIDI keyboard follows it).
    pick_sent: Option<Option<u32>>,
    /// The picked track the tone was last switched to (so it switches once per pick).
    tone_synced: Option<u32>,
    /// The interface input the line input was last asked to connect to.
    line_synced: Option<u8>,
    track_ui: track::State,
    eq_ui: eq::State,
    master_eq_ui: eq::State,
    /// The headphone tunings, and the Phones pill's popup.
    phones: aquafire_studio_model::Headphones,
    phones_ui: phones::State,
    /// The limiter's reduction for the meter, dB, with a short decay.
    meter_reduction: f32,
    meter_squeeze: f32,
    drums: Drums,
    /// The drum editor over the song area.
    roll: roll::State,
    /// The Tab view (a guitar track's tablature over the song area).
    tab: tab::State,
    pitch: pitch::State,
    /// The tuner panel: open, its pitch reader (made when first opened), what it hears.
    tuner_open: bool,
    /// Under the Tuner button: where the panel hangs.
    tuner_at: Pos2,
    tuner: Option<aquafire_studio_devices::tuner::Tuner>,
    tuner_buf: Vec<f32>,
    tuner_reading: Option<aquafire_studio_devices::tuner::Reading>,
    /// The group picked in the lanes' group strip (its card leads the inspector).
    selected_group: Option<u32>,
    group_ui: track::GroupState,
    stack_ui: stack::State,
    /// Starred captures and IRs (album-relative), saved in the album's `starred.json`.
    starred: std::collections::BTreeSet<String>,
    /// Guitar in/out peaks in dBFS with a short decay, and the input's slow peak.
    tone_in_db: f32,
    tone_out_db: f32,
    tone_hold_db: f32,
    /// Peaks into and out of the amp capture (dBFS, short decay).
    tone_amp_db: (f32, f32),
    /// The compressor's gain reduction, falling back slowly like a VU needle.
    tone_squash_db: f32,
    /// Waveforms of recorded takes by (track id, take id), and the song they belong to.
    take_peaks: HashMap<(u32, u32), Arc<Vec<f32>>>,
    /// The audio each take's waveform was drawn from.
    take_peaks_of: HashMap<(u32, u32), Arc<aquafire_studio_project::Audio>>,
    take_peaks_for: Option<PathBuf>,
    /// The take being written (its number) and where it began (song seconds).
    live_from: Option<(u32, f64)>,
    add_track: Option<AddTrackForm>,
    /// Recording time left on the song's disk (hours), checked every few seconds.
    disk: Option<(Instant, Option<f64>)>,
    /// A short confirmation for the status bar ("take 2 recorded").
    info: Option<(String, Instant)>,
    /// When the audio connections were last checked (lost ones are put back).
    healed_at: Instant,
}

/// How long a drum lane's render wash takes to fade once the render is done.
const RENDER_FADE: Duration = Duration::from_millis(800);

impl App {
    fn new(cc: &eframe::CreationContext) -> App {
        fonts::install(&cc.egui_ctx);
        let saved = Saved::load();
        let scale = saved.scale.unwrap_or(1.5).clamp(1.0, 2.0);
        cc.egui_ctx.set_zoom_factor(scale);
        let theme = theme::FL;
        let album = project::default_album_dir();
        let _ = std::fs::create_dir_all(&album);
        let mut engine = Engine::new(album.clone());
        let transport = engine.transport();
        let render = engine.render_state();
        transport.set_volume_db(saved.volume_db.unwrap_or(0.0));
        transport.set_repeat(saved.repeat);
        let phones = aquafire_studio_model::Headphones::load();
        transport.phones.set(phones.heard());
        // Pro Audio first, then the client (the Pro Audio ports only exist after the switch).
        let profile = aquafire_studio_audio::ProfileGuard::engage(aquafire_studio_audio::SCARLETT_CARD);
        let frames = saved
            .buffer
            .filter(|b| BUFFER_CHOICES.contains(b))
            .unwrap_or(DEFAULT_FRAMES);
        let meters = engine.tone.meters();
        let guitar = engine.tone.take_processor().map(|tone| {
            let (recorder, capture) = aquafire_studio_engine::record::Recorder::new();
            engine.attach_recorder(recorder);
            aquafire_studio_audio::Guitar { tone, port: engine.tone.rig.input.clone(), capture: Some(capture) }
        });
        let midi = Some(aquafire_studio_audio::MidiIn { record: engine.midi_capture() });
        let mut audio = aquafire_studio_audio::Audio::start(render, transport.clone(), frames, guitar, midi);
        // The playback device picked last time, while it is plugged in.
        if let Some(dev) = &saved.output
            && audio.outputs().iter().any(|d| &d.name == dev)
            && let Err(e) = audio.set_output(dev)
        {
            log::warn!("playback device: {e}");
        }
        let (tx, rx) = channel();
        let mut app = App {
            buffer_asked: None,
            engine: Arc::new(Mutex::new(engine)),
            transport,
            _profile: profile,
            audio,
            snap: Snapshot::default(),
            loading: aquafire_studio_engine::Loading::default(),
            rendering: Vec::new(),
            kit_untouched: false,
            kit_without: None,
            kit_cmp: kit::Compare::default(),
            kit_was_showing: false,
            kit_back: None,
            folds_set: false,
            peaks: HashMap::new(),
            peaks_for: None,
            tx,
            rx,
            busy: None,
            mode: Mode::Arrange,
            ai: {
                let mut ai = aquafire_studio_ai::Settings::default();
                if let Some(m) = saved.ai_model.as_deref().and_then(aquafire_studio_ai::model_id) {
                    ai.model = Some(m.to_string());
                }
                ai
            },
            chat: chat::Chat::default(),
            chat_back: Mode::Arrange,
            chat_for: None,
            chat_input: String::new(),
            chat_queue: Default::default(),
            chat_cancel: None,
            control: None,
            extra: Arc::new(Mutex::new(aquafire_studio_control::Extra::default())),
            selection: None,
            range_all_tracks: false,
            error: None,
            theme,
            zips: project::find_stem_zips(&project::default_stems_dir()),
            album_songs: Vec::new(),
            albums: Default::default(),
            song_infos: Default::default(),
            songs: Default::default(),
            show_import: false,
            saved,
            scale,
            repaint: Arc::new(Mutex::new(Some(cc.egui_ctx.clone()))),
            meter_peak: 0.0,
            updater: update::Watcher::new(self_exe()),
            last_input: Instant::now(),
            resume: update::take_resume(),
            updated_at: None,
            meters,
            tone_ui: tone::State::default(),
            library: None,
            scanning: false,
            t3k: T3k { signed_in: t3k3::signed_in(), ..Default::default() },
            bouncing: Bouncing::default(),
            selected_track: None,
            producer: producer::State::default(),
            rec_notes: Vec::new(),
            pick_sent: None,
            tone_synced: None,
            line_synced: None,
            track_ui: track::State::default(),
            eq_ui: eq::State::default(),
            master_eq_ui: eq::State::default(),
            phones,
            phones_ui: phones::State::default(),
            meter_reduction: 0.0,
            meter_squeeze: 0.0,
            drums: Drums::default(),
            roll: roll::State::default(),
            rides_edit: false,
            tab: tab::State::default(),
            pitch: pitch::State::default(),
            tuner_open: false,
            tuner_at: Pos2::new(640.0, 64.0),
            tuner: None,
            tuner_buf: Vec::new(),
            tuner_reading: None,
            selected_group: None,
            group_ui: track::GroupState::default(),
            stack_ui: stack::State::default(),
            starred: project::stars::load(&album),
            tone_in_db: -120.0,
            tone_out_db: -120.0,
            tone_hold_db: -120.0,
            tone_amp_db: (-120.0, -120.0),
            tone_squash_db: 0.0,
            take_peaks: HashMap::new(),
            take_peaks_of: HashMap::new(),
            take_peaks_for: None,
            live_from: None,
            add_track: None,
            disk: None,
            healed_at: Instant::now(),
            info: None,
        };
        if let Some(r) = &app.resume {
            app.updated_at = Some(Instant::now());
            app.mode = MODES.get(r.mode).map(|m| m.1).unwrap_or(Mode::Arrange);
            app.chat_input = r.chat_input.clone();
            if let Some(ws) = r.workspace.clone() {
                update::return_to_workspace(ws);
            }
        }
        apply_visuals(&cc.egui_ctx, &app.theme);
        app.refresh_library();
        app.start_control();
        let last = app
            .resume
            .as_ref()
            .and_then(|r| r.song.clone())
            .or_else(|| app.saved.last_song.clone())
            .filter(|p| p.join(aquafire_studio_model::SONG_FILE).is_file())
            .or_else(|| app.album_songs.first().cloned());
        if let Some(p) = last {
            app.run(
                vec![(Command::OpenSong { path: p }, Who::You)],
                "Opening the song…",
            );
        }
        app
    }

    /// Puts the assistant on another model, from the next message on, and remembers it.
    fn set_ai_model(&mut self, said: &str) -> Result<(), String> {
        let id = aquafire_studio_ai::model_id(said).ok_or_else(|| format!("no model called {said:?}: {}", aquafire_studio_ai::MODELS.iter().map(|m| m.0.trim_start_matches("claude-")).collect::<Vec<_>>().join(", ")))?;
        self.ai.model = Some(id.to_string());
        self.saved.ai_model = Some(id.to_string());
        self.saved.store();
        self.info = Some((format!("Assistant: {} from the next message", aquafire_studio_ai::model_name(id)), Instant::now()));
        Ok(())
    }

    /// Reads the albums again: their songs in order, and each song's tempo, length and tracks.
    fn refresh_library(&mut self) {
        let root = self.album_dir();
        self.albums = project::albums::Library::load(&root);
        self.album_songs = self.albums.folders(&root);
        self.song_infos = self.albums.albums.iter().flat_map(|a| a.songs.iter()).filter_map(|s| project::albums::song_info(&root, s).map(|i| (s.clone(), i))).collect();
    }

    /// The open song's folder name: what the albums list it by.
    fn song_folder(&self) -> Option<String> {
        self.peaks_for.as_ref().and_then(|d| d.file_name()).and_then(|n| n.to_str()).map(str::to_string)
    }

    /// Opens or closes the Songs panel. Opening reads the albums and the stem zips again and
    /// shows the open song's album.
    fn songs_show(&mut self, open: bool) {
        if open && !self.songs.open {
            self.refresh_library();
            self.zips = project::find_stem_zips(&project::default_stems_dir());
            if let Some((a, _)) = self.song_folder().and_then(|f| self.albums.place(&f)) {
                self.songs.album = a;
            }
            self.songs.filter.clear();
            self.songs.adding = false;
        }
        self.songs.open = open;
    }

    /// Why another song cannot be opened right now, if it cannot.
    fn song_locked(&self) -> Option<&'static str> {
        if self.snap.recording.is_some() {
            Some("Recording: stop it to open another song.")
        } else if self.busy.is_some() {
            Some("Busy: wait for the song that is opening.")
        } else {
            None
        }
    }

    /// The song after (true) or before the open one on its album.
    fn step_song(&mut self, forward: bool) {
        if let Some(why) = self.song_locked() {
            self.error = Some((why.to_string(), Instant::now()));
            return;
        }
        self.run(vec![(if forward { Command::NextSong } else { Command::PreviousSong }, Who::You)], "Opening the song…");
    }

    /// Draws the Songs panel and does what was asked in it.
    fn songs_ui(&mut self, ctx: &egui::Context) {
        if !self.songs.open {
            return;
        }
        let t = self.theme;
        let current = self.song_folder();
        let v = songs::View { t: &t, lib: &self.albums, infos: &self.song_infos, zips: &self.zips, current: current.as_deref(), locked: self.song_locked(), stems_dir: project::default_stems_dir().display().to_string() };
        let acts = songs::show(ctx, &mut self.songs, &v);
        let root = self.album_dir();
        for a in acts {
            match a {
                songs::Action::Open(song) => {
                    self.songs.open = false;
                    self.run(vec![(Command::OpenSong { path: root.join(song) }, Who::You)], "Opening the song…");
                }
                songs::Action::Import { path, album } => {
                    self.songs.open = false;
                    self.run(vec![(Command::ImportZip { path, album: Some(album) }, Who::You)], "Importing and analysing…");
                }
                songs::Action::NewAlbum(name) => self.album_cmd(Command::NewAlbum { name }),
                songs::Action::RenameAlbum { album, name } => self.album_cmd(Command::RenameAlbum { album, name }),
                songs::Action::DeleteAlbum(album) => self.album_cmd(Command::DeleteAlbum { album }),
                songs::Action::Move { song, album, position } => self.album_cmd(Command::MoveSong { song, album, position }),
            }
        }
    }

    fn album_cmd(&mut self, cmd: Command) {
        self.quick(cmd);
        self.refresh_library();
        self.songs.album = self.songs.album.min(self.albums.albums.len().saturating_sub(1));
    }

    /// Runs commands on a worker thread (anything that may take a while).
    fn run(&mut self, cmds: Vec<(Command, Who)>, busy: &str) {
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        let ctx_repaint = self.repaint.clone();
        let from_ai = cmds.iter().any(|(_, w)| *w == Who::Ai);
        self.busy = Some(busy.to_string());
        std::thread::spawn(move || {
            let mut e = engine.lock().unwrap_or_else(|p| p.into_inner());
            let before = e.song_dir().map(|p| p.to_path_buf());
            let mut results = Vec::new();
            for (c, who) in cmds {
                results.push(e.execute(c, who).map_err(|err| err.to_string()));
            }
            let after = e.song_dir().map(|p| p.to_path_buf());
            let loaded = results.iter().any(|r| {
                r.as_ref()
                    .map(|s| s.starts_with("Imported") || s.starts_with("Opened") || s.starts_with("Merged"))
                    .unwrap_or(false)
            });
            let peaks = if loaded || before != after { song_peaks(&e) } else { None };
            let _ = tx.send(Done::Commands {
                results,
                peaks,
                from_ai,
            });
            if let Some(c) = ctx_repaint.lock().ok().and_then(|g| g.clone()) {
                c.request_repaint();
            }
        });
    }

    /// Runs a quick command on the UI thread (falls back to a worker if a job holds the engine).
    /// Picking a track recorded here puts its tone in use. Other tracks leave the tone alone.
    fn follow_track_tone(&mut self) {
        let recorded = |t: &aquafire_studio_model::Track| t.takes_a_tone();
        let pick = self.selected_track.filter(|id| self.snap.song.as_ref().and_then(|s| s.track(*id)).is_some_and(recorded));
        // A picked group whose stack has a tone: the tone is reached through one of its tracks.
        let pick = pick.or_else(|| {
            let s = self.snap.song.as_ref()?;
            let g = self.selected_group.filter(|_| self.selected_track.is_none())?;
            s.members(g).find(|t| recorded(t) && s.tone_group(t).is_some()).map(|t| t.id)
        });
        if pick == self.tone_synced {
            return;
        }
        self.tone_synced = pick;
        if let Some(id) = pick
            && self.snap.tone_track.map(|t| t.0) != Some(id)
            && !self.transport.recording()
        {
            self.quick(Command::TrackTone { track: Some(id.to_string()) });
        }
    }

    fn quick(&mut self, cmd: Command) {
        let engine = self.engine.clone();
        let r = match engine.try_lock() {
            Ok(mut e) => e.execute(cmd, Who::You).map_err(|e| e.to_string()),
            Err(_) => {
                self.run(vec![(cmd, Who::You)], "Working…");
                return;
            }
        };
        if let Err(e) = r {
            self.error = Some((e, Instant::now()));
        }
    }

    /// Reads the album's tones, captures and IRs on a worker (captures are opened to read them).
    fn scan_tone_library(&mut self) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        let album = self.snap.tone.album.clone();
        let album = if album.as_os_str().is_empty() { project::default_album_dir() } else { album };
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let lib = aquafire_studio_engine::tone::scan_library(&album);
            let _ = tx.send(Done::ToneLibrary(lib));
            if let Some(c) = repaint.lock().ok().and_then(|g| g.clone()) {
                c.request_repaint();
            }
        });
    }

    /// The Kit view shows: the Tone tab with a drum track picked (a drum track's sound is its
    /// kit, as a guitar track's is its tone).
    /// The picked track plays through its group's tone: the tone is shown on the group.
    fn tone_on_group(&self) -> bool {
        self.snap.song.as_deref().is_some_and(|s| self.selected_track.and_then(|id| s.track(id)).is_some_and(|t| s.tone_group(t).is_some()))
    }

    fn kit_view_shows(&self) -> bool {
        self.mode == Mode::Tone && self.snap.song.as_deref().is_some_and(|s| self.selected_track.and_then(|id| s.track(id)).is_some_and(|t| t.is_drums()))
    }

    /// Goes to the Kit view (the Tone tab) or back to the tab it was opened from.
    fn show_kit(&mut self, open: bool) {
        if open && self.mode != Mode::Tone {
            self.kit_back = Some(self.mode);
            self.mode = Mode::Tone;
        } else if !open && self.mode == Mode::Tone {
            self.mode = self.kit_back.take().unwrap_or(Mode::Arrange);
        }
    }

    /// The Kit view in the song area: the picked drum track's kit (`bar`: its COMPARE bar,
    /// which stays put above the scrolling column).
    fn kit_workbench(&mut self, ui: &mut egui::Ui, bar: bool) {
        let t = theme::FL;
        let Some(song) = self.snap.song.clone() else { return };
        let Some(tr) = self.selected_track.and_then(|id| song.track(id)) else { return };
        let Some(m) = &tr.midi else { return };
        let d = &mut self.drums;
        let player = d.player.clone().filter(|_| d.player_for == Some(tr.id));
        let Some(kit_file) = m.instrument.kit() else { return };
        let kit = d.kits.iter().find(|k| &k.file == kit_file);
        let clock = self.transport.clock();
        let sr = self.audio.status().sample_rate.max(1) as f64;
        let lit = |key: u8| {
            let last = player.as_ref().map_or(0, |p| p.last_hit(key));
            if last == 0 || last > clock { 0.0 } else { (1.0 - (clock - last) as f64 / (0.25 * sr)).max(0.0) as f32 }
        };
        let pads: Vec<drums::Pad> = kit
            .map(drums::pads_of)
            .unwrap_or_default()
            .into_iter()
            .map(|(name, key)| {
                let l = kit.map_or(0.0, |k| k.map.iter().filter(|(_, n)| *n == name).map(|(k, _)| lit(*k)).fold(0.0, f32::max));
                drums::Pad { name, key, lit: l }
            })
            .collect();
        let v = kit::View {
            t: &t,
            track: tr,
            kit_name: kit.map(|k| k.name.clone()).unwrap_or_else(|| m.instrument.label()),
            mics: kit.map_or(&[], |k| k.channels.as_slice()),
            pads: &pads,
            ready: player.as_ref().is_some_and(|p| p.status() == aquafire_studio_engine::instrument::Status::Ready),
            profiles: &d.profiles,
            untouched: self.kit_untouched,
            without: self.kit_without.as_deref(),
            playing: self.transport.playing(),
            cmp: &self.kit_cmp,
        };
        let acts = if bar { kit::compare_bar(ui, &mut d.kit_ui, &v) } else { kit::workbench(ui, &mut d.kit_ui, &v) };
        let track = tr.name.clone();
        let names: Vec<String> = v.mics.to_vec();
        let can_focus = !self.transport.playing() && self.kit_cmp.status == "ready";
        // What Focus is on now: part, mic, only its own mics.
        let mut on = self.kit_cmp.focus.as_ref().and_then(|f| Some((aquafire_studio_model::KIT_PARTS.iter().position(|p| *p == f.part)?, f.mic.clone(), f.solo)));
        for a in acts {
            match a {
                kit::Action::Run(cmd) => {
                    // A change is heard in Focus: its drum loops alone, and Before is the mix
                    // as it was just before this change.
                    if let Some((part, mic, own)) = kit::focus_for(&cmd).filter(|_| can_focus) {
                        // A mic that is barely heard plays by itself, or nothing done to it would be.
                        let own = own || mic.as_ref().and_then(|m| names.iter().position(|n| n == m)).is_some_and(|k| self.kit_cmp.faint(k).is_some());
                        let fresh = on.as_ref().is_none_or(|c| c.0 != part) || self.drums.kit_ui.auto != Some((part, own));
                        let other_mic = on.as_ref().is_some_and(|c| c.1 != mic);
                        if fresh || other_mic {
                            self.drums.kit_ui.auto = Some((part, own));
                            let solo = fresh.then_some(own);
                            on = Some((part, mic.clone(), solo.unwrap_or(on.as_ref().is_some_and(|c| c.2))));
                            self.quick(Command::KitFocus { track: Some(track.clone()), part: Some(aquafire_studio_model::KIT_PARTS[part].to_string()), mic, on: true, solo });
                        }
                    }
                    let rescan = matches!(cmd, Command::SaveKitProfile { .. } | Command::RenameKitProfile { .. });
                    self.quick(cmd);
                    if rescan {
                        self.drums.profiles = aquafire_studio_model::KitProfile::list(&self.snap.tone.album);
                    }
                }
                kit::Action::Hit(key, vel) => {
                    // While Focus loops, a click on a drum picks it (Focus follows) without a hit on top.
                    if let Some(p) = player.as_ref().filter(|_| on.is_none()) {
                        p.hit(key, vel);
                    }
                }
                kit::Action::Close => self.show_kit(false),
            }
        }
    }

    /// The Tone workbench in the right-hand column.
    fn tone_workbench(&mut self, ui: &mut egui::Ui) {
        if self.library.is_none() && !self.scanning {
            self.scan_tone_library();
        }
        let t = theme::FL;
        let s = &self.snap.tone;
        let v = tone::View {
            t: &t,
            tone: &s.tone,
            amp: s.amp.as_ref(),
            pedal: s.pedal.as_ref(),
            rig: &s.rig,
            problems: &s.problems,
            library: self.library.as_ref(),
            album: &s.album,
            busy: self.busy.as_deref(),
            squash_db: self.tone_squash_db,
            levels: [self.tone_in_db, self.tone_amp_db.0, self.tone_amp_db.1],
            t3k: t3k::View {
                signed_in: self.t3k.signed_in,
                signing: self.t3k.signing.as_ref(),
                page: self.t3k.page.as_ref(),
                shown: self.t3k.shown.as_ref(),
                searching: self.t3k.searching,
                error: self.t3k.error.as_deref(),
                have: &self.t3k.have,
                downloading: self.t3k.downloading.lock().ok().and_then(|g| *g),
            },
            sample_rate: self.audio.status().sample_rate.max(1),
            starred: &self.starred,
            owner: self.snap.tone_track.and_then(|(id, own)| self.snap.song.as_ref()?.track(id).map(|tr| (tr.name.as_str(), own))),
            group: self.snap.tone_track.and_then(|(id, _)| {
                let s = self.snap.song.as_ref()?;
                s.tone_group(s.track(id)?).map(|g| g.name.as_str())
            }),
            under: self.snap.tone_track.and_then(|(id, _)| {
                let s = self.snap.song.as_ref()?;
                s.group_tone(s.track(id)?).map(|g| g.name.as_str())
            }),
        };
        let acts = tone::workbench(ui, &mut self.tone_ui, &v);
        for a in acts {
            match a {
                tone::Action::Run(cmd) => self.quick(cmd),
                tone::Action::Load(cmd) => {
                    let label = match &cmd {
                        Command::LoadCapture { .. } => "Loading the capture…",
                        Command::LoadCab { .. } => "Loading the IR…",
                        _ => "Loading the tone…",
                    };
                    self.run(vec![(cmd, Who::You)], label);
                }
                tone::Action::Rescan => {
                    self.library = None;
                    self.scan_tone_library();
                }
                tone::Action::T3k(a) => self.t3k_action(a),
                tone::Action::Star(key) => self.toggle_star(&key),
                tone::Action::OpenFolder(dir) => {
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(e) = std::process::Command::new("xdg-open").arg(&dir).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn() {
                        self.error = Some((format!("Couldn't open {}: {e}", dir.display()), Instant::now()));
                    }
                }
            }
        }
    }

    fn bounce_opts(&mut self) -> aquafire_studio_engine::bounce::Options {
        if self.bouncing.opts.is_none() {
            self.bouncing.opts = Some(aquafire_studio_engine::bounce::Options::load(&self.album_dir()));
        }
        self.bouncing.opts.clone().unwrap_or_default()
    }

    fn bounce_action(&mut self, a: bounce::Action) {
        match a {
            bounce::Action::Set(o) => {
                if let Err(e) = o.save(&self.album_dir()) {
                    self.error = Some((format!("Couldn't save the bounce settings: {e}"), Instant::now()));
                }
                self.bouncing.opts = Some(o);
            }
            bounce::Action::Choose { then_bounce } => {
                if self.bouncing.choosing {
                    return;
                }
                self.bouncing.choosing = true;
                let start = self.bounce_opts().folder.filter(|f| f.is_dir()).unwrap_or_else(|| self.album_dir());
                self.spawn_done(move || Done::BounceFolder(bounce::pick_folder(&start), then_bounce));
            }
            bounce::Action::Bounce => self.start_bounce(),
            bounce::Action::Open(dir) => {
                if let Err(e) = std::process::Command::new("xdg-open").arg(&dir).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn() {
                    self.error = Some((format!("Couldn't open {}: {e}", dir.display()), Instant::now()));
                }
            }
        }
    }

    /// Bounces with the saved settings on a worker (the engine is only held to gather the job).
    fn start_bounce(&mut self) {
        if self.bouncing.running {
            return;
        }
        let o = self.bounce_opts();
        if o.folder.is_none() {
            self.bounce_action(bounce::Action::Choose { then_bounce: true });
            return;
        }
        let job = self.engine.lock().unwrap_or_else(|p| p.into_inner()).bounce_job(&o);
        match job {
            Ok(job) => {
                self.bouncing.running = true;
                self.bouncing.progress.store(0, std::sync::atomic::Ordering::Relaxed);
                let p = self.bouncing.progress.clone();
                self.spawn_done(move || Done::Bounced(aquafire_studio_engine::bounce::run(&job, &o, &p)));
            }
            Err(e) => self.bouncing.last = Some(Err(e.to_string())),
        }
    }

    /// Bounces one track alone (its level and pan, no master or limiter) with the Mix settings.
    fn start_track_bounce(&mut self, id: u32) {
        if self.bouncing.running {
            return;
        }
        let o = self.bounce_opts();
        if o.folder.is_none() {
            self.bouncing.then_track = Some(id);
            self.bounce_action(bounce::Action::Choose { then_bounce: true });
            return;
        }
        let job = self.engine.lock().unwrap_or_else(|p| p.into_inner()).bounce_track_job(&o, id);
        match job {
            Ok(job) => {
                self.bouncing.running = true;
                self.bouncing.progress.store(0, std::sync::atomic::Ordering::Relaxed);
                let p = self.bouncing.progress.clone();
                self.spawn_done(move || Done::Bounced(aquafire_studio_engine::bounce::run(&job, &o, &p)));
            }
            Err(e) => self.error = Some((e.to_string(), Instant::now())),
        }
    }

    /// The album folder the Tone library lives in.
    fn album_dir(&self) -> PathBuf {
        let a = self.snap.tone.album.clone();
        if a.as_os_str().is_empty() { project::default_album_dir() } else { a }
    }

    /// Runs `job` on a worker and hands its result to the UI loop.
    fn spawn_done(&self, job: impl FnOnce() -> Done + Send + 'static) {
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let _ = tx.send(job());
            if let Some(c) = repaint.lock().ok().and_then(|g| g.clone()) {
                c.request_repaint();
            }
        });
    }

    /// Stars or unstars a capture or IR (album-relative path) and says so in the status bar.
    fn toggle_star(&mut self, key: &str) {
        let album = self.album_dir();
        let key = Path::new(key).strip_prefix(&album).map(|p| p.display().to_string()).unwrap_or_else(|_| key.to_string());
        let name = Path::new(&key).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        match project::stars::toggle(&album, &mut self.starred, &key) {
            Ok(on) => self.info = Some((format!("{} {name}", if on { "★ Starred" } else { "Unstarred" }), Instant::now())),
            Err(e) => self.error = Some((format!("Couldn't save the stars: {e}"), Instant::now())),
        }
    }

    /// The TONE3000 tab's buttons. Nothing reaches the network unless one was pressed.
    fn t3k_action(&mut self, a: t3k::Action) {
        match a {
            t3k::Action::SignIn => {
                self.t3k.error = None;
                let tx = self.tx.clone();
                let repaint = self.repaint.clone();
                std::thread::spawn(move || {
                    let ping = || {
                        if let Some(c) = repaint.lock().ok().and_then(|g| g.clone()) {
                            c.request_repaint();
                        }
                    };
                    match t3k3::device_start() {
                        Ok(d) => {
                            let _ = tx.send(Done::T3kCode(Ok((d.user_code.clone(), d.url.clone()))));
                            ping();
                            let _ = tx.send(Done::T3kSignedIn(t3k3::device_wait(&d)));
                        }
                        Err(e) => {
                            let _ = tx.send(Done::T3kCode(Err(e)));
                        }
                    }
                    ping();
                });
            }
            t3k::Action::SignOut => {
                t3k3::sign_out();
                self.t3k = T3k { have: std::mem::take(&mut self.t3k.have), ..Default::default() };
            }
            t3k::Action::Search(s) => {
                if self.t3k.searching {
                    return;
                }
                self.t3k.searching = true;
                self.spawn_done(move || {
                    let r = t3k3::search(&s);
                    Done::T3kPage(s, r)
                });
            }
            t3k::Action::Download { tone, all } => {
                let prog = self.t3k.downloading.clone();
                if let Ok(mut g) = prog.lock() {
                    if g.is_some() {
                        return;
                    }
                    *g = Some((tone.id, 0, 0));
                }
                let album = self.album_dir();
                let repaint = self.repaint.clone();
                self.spawn_done(move || {
                    let id = tone.id;
                    let r = t3k3::download(&album, &tone, all, &|done, of| {
                        if let Ok(mut g) = prog.lock() {
                            *g = Some((id, done, of));
                        }
                        if let Some(c) = repaint.lock().ok().and_then(|g| g.clone()) {
                            c.request_repaint();
                        }
                    });
                    Done::T3kGot(tone.title.clone(), r)
                });
            }
            t3k::Action::Open(url) => open_url(&url),
        }
    }

    /// Opens the control socket the assistant's MCP server talks to.
    fn start_control(&mut self) {
        let engine = self.engine.clone();
        let extra = self.extra.clone();
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        let handler = move |tool: &str, args: &serde_json::Value| {
            // The app's own commands and state are the UI thread's: hand them over and wait.
            if tool == "app_command" || tool == "app_state" {
                let (rtx, rrx) = channel();
                let sent = if tool == "app_command" { tx.send(Done::App(args.clone(), rtx)) } else { tx.send(Done::AppState(rtx)) };
                if sent.is_err() {
                    return Err("Aquafire Studio is closing".into());
                }
                if let Some(c) = repaint.lock().ok().and_then(|g| g.clone()) {
                    c.request_repaint();
                }
                return rrx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| {
                    Err("Aquafire Studio's window didn't answer within 5 s (is it hidden, or busy?)".into())
                });
            }
            let extra = extra.lock().map(|x| x.clone()).unwrap_or_default();
            let mut e = engine.lock().unwrap_or_else(|p| p.into_inner());
            let before = e.song_dir().map(|p| p.to_path_buf());
            let r = aquafire_studio_control::call(&mut e, tool, args, &extra);
            let loads = args.get("commands").and_then(|c| c.as_array()).is_some_and(|cs| {
                cs.iter().any(|c| matches!(c.get("cmd").and_then(|v| v.as_str()), Some("import_zip" | "open_song" | "next_song" | "previous_song" | "merge_tracks")))
            });
            let peaks = if loads || e.song_dir() != before.as_deref() { song_peaks(&e) } else { None };
            drop(e);
            let albums = args.get("commands").and_then(|c| c.as_array()).is_some_and(|cs| {
                cs.iter().any(|c| matches!(c.get("cmd").and_then(|v| v.as_str()), Some("new_album" | "rename_album" | "delete_album" | "move_song")))
            });
            if peaks.is_some() || albums {
                let _ = tx.send(Done::Remote { peaks });
            }
            if let Some(c) = repaint.lock().ok().and_then(|g| g.clone()) {
                c.request_repaint();
            }
            r
        };
        let path = aquafire_studio_control::default_socket();
        match aquafire_studio_control::serve(&path, Arc::new(handler)) {
            Ok(s) => self.control = Some(s),
            Err(e) => log::error!("the assistant's control socket could not start at {}: {e}", path.display()),
        }
    }

    /// Keeps the control socket's view of the app current.
    fn refresh_extra(&mut self) {
        let sel = match (self.selection, self.snap.song.as_deref()) {
            (Some(sel), Some(s)) => {
                let track = s.tracks.iter().find(|t| t.id == sel.track).map(|t| t.name.clone()).unwrap_or_default();
                Some(if sel.is_range() {
                    format!("{track}, a range from bar {} to bar {}", aquafire_studio_engine::fmt_bar((s.s_to_bar(sel.a_s) * 100.0).round() / 100.0), aquafire_studio_engine::fmt_bar((s.s_to_bar(sel.b_s) * 100.0).round() / 100.0))
                } else {
                    format!("{track}, the clip at bar {}", aquafire_studio_engine::fmt_bar((s.s_to_bar(sel.a_s) * 100.0).round() / 100.0))
                })
            }
            _ => None,
        };
        let picked = self.selected_track.and_then(|id| self.snap.song.as_deref().and_then(|s| s.track(id))).map(|t| format!("the track {} (its card is open)", t.name));
        let picked = picked.or_else(|| self.selected_group.and_then(|id| self.snap.song.as_deref().and_then(|s| s.group(id))).map(|g| format!("the group {} (its card is open)", g.name)));
        // In the Producer tab the scope is said first: questions are about it unless they name something else.
        let scope = (self.mode == Mode::Chat).then(|| self.snap.song.as_deref().map(|s| format!("the Producer tab is working on {}: take the request as about that unless it names something else", self.producer.about(s)))).flatten();
        let picked = match (scope, picked) {
            (Some(a), Some(b)) => Some(format!("{a}; {b}")),
            (a, b) => a.or(b),
        };
        let sel = match (sel, picked) {
            (Some(a), Some(b)) => Some(format!("{a}; also {b}")),
            (a, b) => a.or(b),
        };
        let x = aquafire_studio_control::Extra {
            zips: self.zips.iter().map(|g| (g[0].title.clone(), g[0].path.display().to_string())).collect(),
            album_songs: self.album_songs.iter().map(|p| (p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string(), p.display().to_string())).collect(),
            mode: format!("{:?}", self.mode),
            selection: sel,
        };
        if let Ok(mut g) = self.extra.lock() {
            *g = x;
        }
    }

    fn chat_busy(&self) -> bool {
        self.chat_cancel.is_some() || self.chat.turns.last().is_some_and(|t| t.state == chat::State::Running)
    }

    /// Switches to the open song's conversation (not while the assistant is working).
    fn follow_song_chat(&mut self) {
        if self.chat_busy() || self.chat_for == self.snap.song_dir {
            return;
        }
        self.chat.save(self.chat_for.as_deref());
        self.chat_for = self.snap.song_dir.clone();
        self.chat = chat::Chat::load(self.chat_for.as_deref());
    }

    /// Shows the Chat tab, or goes back to the tab it was opened from.
    fn show_chat(&mut self, open: bool) {
        if open && self.mode != Mode::Chat {
            self.chat_back = self.mode;
            self.mode = Mode::Chat;
        } else if !open && self.mode == Mode::Chat {
            self.mode = self.chat_back;
        }
    }

    fn ask(&mut self, request: String) {
        let request = request.trim().to_string();
        if request.is_empty() {
            return;
        }
        if self.chat_busy() {
            self.chat_queue.push_back(request);
            return;
        }
        self.refresh_extra();
        let mark = self.engine.try_lock().ok().map(|e| e.history().len());
        self.chat.turns.push(chat::Turn::new(request.clone(), mark));
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.chat_cancel = Some(cancel.clone());
        let settings = self.ai.clone();
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        let wake = move || {
            if let Some(c) = repaint.lock().ok().and_then(|g| g.clone()) {
                c.request_repaint();
            }
        };
        if settings.backend == aquafire_studio_ai::Backend::Codex {
            // Codex: the one-shot path (commands in the reply, run afterwards).
            let x = self.extra.lock().map(|x| x.clone()).unwrap_or_default();
            let ctx = aquafire_studio_ai::Context { summary: self.engine.try_lock().ok().and_then(|e| e.summary()), zips: x.zips, album_songs: x.album_songs, mode: x.mode };
            std::thread::spawn(move || {
                let r = aquafire_studio_ai::ask(&settings, &request, &ctx).map_err(|e| e.to_string());
                let _ = tx.send(Done::Ai(r));
                wake();
            });
            return;
        }
        let Some(sock) = self.control.as_ref().map(|c| c.path().display().to_string()) else {
            if let Some(t) = self.chat.running() {
                t.state = chat::State::Failed("the control socket isn't running, so the assistant can't reach the song (see aquafire-studio.log)".into());
            }
            self.chat_cancel = None;
            return;
        };
        let mcp = aquafire_studio_ai::chat::McpServer { command: self_exe(), args: vec!["mcp".into(), "--socket".into(), sock] };
        let session = match &self.chat.session {
            Some(id) => aquafire_studio_ai::chat::Session { id: id.clone(), resume: true },
            None => aquafire_studio_ai::chat::Session::new(),
        };
        // Long tool calls (an import) can be quiet for a while.
        let settings = aquafire_studio_ai::Settings { timeout: settings.timeout.max(Duration::from_secs(240)), ..settings };
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let w2 = wake.clone();
            let r = aquafire_studio_ai::chat::turn(&settings, &session, &request, &mcp, &cancel, move |ev| {
                let _ = tx2.send(Done::ChatEvent(ev));
                w2();
            });
            let _ = tx.send(Done::ChatEnded(r.map_err(|e| e.to_string())));
            wake();
        });
    }

    fn stop_chat(&mut self) {
        if let Some(c) = &self.chat_cancel {
            c.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Whether the last turn's changes are still on top of the undo history.
    fn can_undo_last_turn(&self) -> bool {
        let Some(t) = self.chat.turns.last() else { return false };
        if t.undone || t.state == chat::State::Running {
            return false;
        }
        let (Some(mark), Ok(e)) = (t.mark, self.engine.try_lock()) else { return false };
        let h = e.history();
        h.len() > mark && h[mark..].iter().all(|c| c.who == Who::Ai)
    }

    fn undo_last_turn(&mut self) {
        let Some(mark) = self.chat.turns.last().and_then(|t| t.mark) else { return };
        if let Ok(mut e) = self.engine.try_lock() {
            while e.history().len() > mark && e.history().last().is_some_and(|c| c.who == Who::Ai) {
                e.undo();
            }
        }
        if let Some(t) = self.chat.turns.last_mut() {
            t.undone = true;
        }
        self.chat.save(self.chat_for.as_deref());
    }

    /// Ends the running turn: saves the conversation and logs it.
    fn finish_turn(&mut self, state: chat::State, elapsed: Option<f64>) {
        self.chat_cancel = None;
        let state_done = state == chat::State::Done;
        let song = self.snap.song.as_ref().map(|s| s.name.clone());
        if let Some(t) = self.chat.running() {
            t.state = state;
            t.elapsed_s = elapsed;
            let text = t.text();
            log_exchange(&text, song.as_deref());
        }
        self.chat.save(self.chat_for.as_deref());
        if state_done {
            // The next queued request, if any.
            if let Some(next) = self.chat_queue.pop_front() {
                self.ask(next);
            }
        } else {
            self.unqueue(None);
        }
    }

    /// Takes a queued request (or all of them) back out, into the input so nothing typed is lost.
    fn unqueue(&mut self, index: Option<usize>) {
        let back: Vec<String> = match index {
            Some(i) => self.chat_queue.remove(i).into_iter().collect(),
            None => self.chat_queue.drain(..).collect(),
        };
        for q in back {
            if !self.chat_input.trim().is_empty() {
                self.chat_input.push('\n');
            }
            self.chat_input.push_str(&q);
        }
    }

    fn apply_peaks(&mut self, peaks: Option<(PathBuf, PeakMap)>) {
        if let Some((dir, p)) = peaks {
            self.peaks = p;
            self.peaks_for = Some(dir.clone());
            self.saved.last_song = Some(dir);
            self.saved.store();
            self.refresh_library();
            self.show_import = false;
        }
    }

    fn poll_jobs(&mut self) {
        // The MIDI keyboard plays the picked track.
        if self.pick_sent != Some(self.selected_track)
            && let Ok(mut e) = self.engine.try_lock()
        {
            e.set_picked_track(self.selected_track);
            self.pick_sent = Some(self.selected_track);
        }
        if self.healed_at.elapsed() > Duration::from_secs(1) {
            self.healed_at = Instant::now();
            if let Some(what) = self.audio.heal() {
                self.info = Some((if what == "MIDI keyboard" { "MIDI keyboard connected".to_string() } else { format!("Reconnected the {what}") }, Instant::now()));
            }
        }
        while let Ok(d) = self.rx.try_recv() {
            match d {
                Done::Commands { results, peaks, from_ai } => {
                    self.busy = None;
                    for r in &results {
                        if let Err(e) = r {
                            self.error = Some((e.clone(), Instant::now()));
                        }
                    }
                    if from_ai && self.chat.running().is_some() {
                        if let Some(t) = self.chat.running() {
                            t.items.push(chat::Item::Ran(results));
                        }
                        self.finish_turn(chat::State::Done, None);
                    }
                    self.apply_peaks(peaks);
                }
                Done::Remote { peaks } => {
                    // No peaks: the albums changed, the song did not.
                    if peaks.is_none() {
                        self.refresh_library();
                    }
                    self.apply_peaks(peaks)
                }
                Done::App(args, reply) => {
                    let r = self.app_command(&args);
                    log::info!("app command {args} → {}", match &r { Ok(_) => "done".to_string(), Err(e) => e.clone() });
                    self.refresh_extra();
                    let _ = reply.send(r);
                }
                Done::AppState(reply) => {
                    let _ = reply.send(Ok(self.app_state()));
                }
                Done::ToneLibrary(lib) => {
                    self.scanning = false;
                    self.library = Some(lib);
                    self.t3k.have = t3k3::downloaded(&self.album_dir());
                    self.starred = project::stars::load(&self.album_dir());
                }
                Done::T3kCode(r) => match r {
                    Ok((code, url)) => {
                        open_url(&url);
                        self.t3k.signing = Some((code, url));
                    }
                    Err(e) => self.t3k.error = Some(e),
                },
                Done::T3kSignedIn(r) => {
                    self.t3k.signing = None;
                    match r {
                        Ok(()) => {
                            self.t3k.signed_in = true;
                            self.t3k.error = None;
                            self.info = Some(("Signed in to TONE3000.".into(), Instant::now()));
                        }
                        Err(e) => self.t3k.error = Some(e),
                    }
                }
                Done::T3kPage(search, r) => {
                    self.t3k.searching = false;
                    match r {
                        Ok(p) => {
                            self.t3k.page = Some(p);
                            self.t3k.shown = Some(search);
                            self.t3k.error = None;
                        }
                        Err(e) => {
                            if !t3k3::signed_in() {
                                self.t3k.signed_in = false;
                            }
                            self.t3k.error = Some(e);
                        }
                    }
                }
                Done::BounceFolder(r, then) => {
                    self.bouncing.choosing = false;
                    match r {
                        Ok(Some(dir)) => {
                            let mut o = self.bounce_opts();
                            o.folder = Some(dir);
                            self.bounce_action(bounce::Action::Set(o));
                            if then {
                                match self.bouncing.then_track.take() {
                                    Some(id) => self.start_track_bounce(id),
                                    None => self.start_bounce(),
                                }
                            }
                        }
                        Ok(None) => self.bouncing.then_track = None,
                        Err(e) => {
                            self.bouncing.then_track = None;
                            self.error = Some((format!("Couldn't ask for a folder: {e}"), Instant::now()));
                        }
                    }
                }
                Done::Bounced(r) => {
                    self.bouncing.running = false;
                    match &r {
                        Ok(rep) => self.info = Some((rep.summary(), Instant::now())),
                        Err(e) => self.error = Some((format!("Bounce failed: {e}"), Instant::now())),
                    }
                    self.bouncing.last = Some(r);
                }
                Done::T3kGot(title, r) => {
                    if let Ok(mut g) = self.t3k.downloading.lock() {
                        *g = None;
                    }
                    match r {
                        Ok(got) => {
                            let rel = got.folder.strip_prefix(self.album_dir()).unwrap_or(&got.folder).display().to_string();
                            self.info = Some((format!("{title}: {} new file{} in {rel} ({} of {}). Load one from the Amps or Cabs tab.", got.new_files, if got.new_files == 1 { "" } else { "s" }, got.have, got.total), Instant::now()));
                        }
                        Err(e) => self.error = Some((format!("{title}: {e}"), Instant::now())),
                    }
                    self.library = None;
                    self.scan_tone_library();
                }
                Done::ChatEvent(ev) => {
                    use aquafire_studio_ai::chat::Event;
                    if let Some(t) = self.chat.running() {
                        match ev {
                            Event::Text(s) => t.push_text(&s),
                            Event::ToolCall { id, name, input } => t.items.push(chat::Item::Tool { id, name, input, result: None, is_error: false }),
                            Event::ToolResult { id, text, is_error } => t.set_result(&id, text, is_error),
                            Event::Notice(n) => t.items.push(chat::Item::Notice(n)),
                        }
                    }
                }
                Done::ChatEnded(r) => match r {
                    Ok(f) => {
                        self.chat.session = Some(f.session_id.clone());
                        self.finish_turn(chat::State::Done, Some(f.elapsed.as_secs_f64()));
                    }
                    Err(e) if e.ends_with(": stopped") => self.finish_turn(chat::State::Stopped, None),
                    Err(e) => {
                        self.error = Some((format!("Assistant: {e}"), Instant::now()));
                        self.finish_turn(chat::State::Failed(e), None);
                    }
                },
                Done::Ai(Ok(reply)) => {
                    if let Some(t) = self.chat.running() {
                        t.push_text(&reply.say);
                        for r in &reply.rejected {
                            t.items.push(chat::Item::Notice(format!("not understood: {r}")));
                        }
                        t.elapsed_s = Some(reply.elapsed.as_secs_f64());
                    }
                    if reply.commands.is_empty() {
                        let el = reply.elapsed.as_secs_f64();
                        self.finish_turn(chat::State::Done, Some(el));
                    } else {
                        let cmds = reply.commands.into_iter().map(|c| (c, Who::Ai)).collect();
                        self.run(cmds, "Applying the assistant's changes…");
                    }
                }
                Done::Ai(Err(e)) => {
                    self.error = Some((format!("Assistant: {e}"), Instant::now()));
                    self.finish_turn(chat::State::Failed(e), None);
                }
            }
        }
    }

    /// Record and Tone mode's buffer (low latency for playing in).
    fn rec_frames(&self) -> u32 {
        self.saved.buffer.filter(|b| BUFFER_CHOICES.contains(b)).unwrap_or(DEFAULT_FRAMES)
    }

    /// Everywhere else's buffer (headroom for playback).
    fn play_frames(&self) -> u32 {
        self.saved.play_buffer.filter(|b| BUFFER_CHOICES.contains(b)).unwrap_or(DEFAULT_PLAY_FRAMES)
    }

    /// The buffer this mode wants: low latency where you play in (Record, Tone, and any
    /// recording), headroom elsewhere.
    fn wanted_frames(&self) -> u32 {
        if matches!(self.mode, Mode::Record | Mode::Tone) || self.transport.recording() { self.rec_frames() } else { self.play_frames() }
    }

    /// Moves PipeWire to the buffer the mode wants, only while stopped (a change mid-play
    /// glitches, and a recording must keep the buffer its latency was measured at).
    fn sync_buffer(&mut self) {
        let st = self.audio.status();
        let want = self.wanted_frames();
        if !st.running || st.buffer == want || self.transport.playing() || self.transport.recording() {
            return;
        }
        if self.buffer_asked.is_some_and(|(b, at)| b == want && at.elapsed() < Duration::from_secs(2)) {
            return;
        }
        log::info!("audio buffer {} → {want} frames ({:?} mode)", st.buffer, self.mode);
        self.audio.set_buffer(want);
        self.audio.reset_counters();
        self.buffer_asked = Some((want, Instant::now()));
    }

    /// The title bar's audio pill: where playback goes and where the guitar comes in, switched
    /// live (the ports are reconnected; audio keeps running).
    fn devices_pill(&mut self, ui: &mut egui::Ui, t: &Theme) {
        let st = self.audio.status();
        if !st.running {
            return;
        }
        let resp = widgets::pill(ui, t, &format!("Audio · {} ▾", short_label(&st.device, 28)));
        let resp = resp.on_hover_text("Playback device and guitar input");
        let mut out_pick = None;
        let mut in_pick = None;
        egui::Popup::from_toggle_button_response(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(340.0).show(|ui| {
            let now = self.audio.output_device();
            ui.label(RichText::new("Playback").color(t.dim));
            for d in self.audio.outputs() {
                let sel = now.as_deref() == Some(d.name.as_str());
                let tip = format!("{}\nLatency compensation was measured on the Scarlett; on other devices it is estimated.", d.ports.join("\n"));
                if ui.selectable_label(sel, &d.label).on_hover_text(tip).clicked() && !sel {
                    out_pick = Some(d.name);
                }
            }
            ui.separator();
            ui.label(RichText::new("Guitar input").color(t.dim));
            let recording = self.transport.recording();
            let cur = self.audio.guitar_port().map(str::to_string);
            for d in self.audio.inputs() {
                let sel = cur.as_deref() == Some(d.name.as_str());
                let r = ui.add_enabled(!recording, egui::Button::selectable(sel, &d.label)).on_hover_text(&d.name).on_disabled_hover_text("Not while recording");
                if r.clicked() && !sel {
                    in_pick = Some(d.name);
                }
            }
        });
        if let Some(dev) = out_pick {
            match self.audio.set_output(&dev) {
                Ok(()) => {
                    self.saved.output = Some(dev);
                    self.saved.store();
                    self.info = Some((format!("Playing through {}", self.audio.status().device), Instant::now()));
                }
                Err(e) => self.error = Some((e, Instant::now())),
            }
        }
        if let Some(port) = in_pick {
            match self.audio.set_input(&port) {
                Ok(()) => {
                    if let Ok(mut e) = self.engine.lock()
                        && let Err(err) = e.tone.set_input(&aquafire_studio_audio::exact(&port))
                    {
                        log::warn!("saving the guitar input: {err}");
                    }
                    self.info = Some((format!("Guitar input: {port}"), Instant::now()));
                }
                Err(e) => self.error = Some((e, Instant::now())),
            }
        }
    }

    fn refresh_snapshot(&mut self) {
        self.sync_buffer();
        if let Ok(mut e) = self.engine.try_lock() {
            e.set_practicing(self.mode == Mode::Practice);
            e.set_record_mode(self.mode == Mode::Record);
            let polled = e.poll();
            self.rec_notes.clear();
            self.rec_notes.extend_from_slice(e.recording_notes());
            self.loading = e.loading();
            let now = e.rendering_tracks();
            for r in self.rendering.iter_mut() {
                match now.iter().find(|(id, _)| *id == r.0) {
                    Some((_, p)) => (r.1, r.2) = (*p, None),
                    None if r.2.is_none() => (r.1, r.2) = (1.0, Some(Instant::now())),
                    None => {}
                }
            }
            for (id, p) in now {
                if !self.rendering.iter().any(|r| r.0 == id) {
                    self.rendering.push((id, p, None));
                }
            }
            self.rendering.retain(|r| r.2.is_none_or(|t| t.elapsed() < RENDER_FADE));
            self.kit_untouched = e.kit_untouched();
            self.kit_without = e.kit_without().map(str::to_string);
            let drum = e.song().and_then(|s| self.selected_track.and_then(|id| s.track(id))).filter(|t| t.midi.is_some()).map(|t| t.id);
            self.kit_cmp = kit::Compare {
                focus: e.kit_focus(),
                report: e.kit_report().cloned(),
                shares: drum.and_then(|id| e.kit_shares(id).copied()),
                status: drum.map(|id| e.kit_focus_status(id)).unwrap_or_default(),
                has_before: e.kit_has_before(),
                before_live: e.kit_without() == Some("before"),
            };
            for m in polled {
                if m.starts_with("Recording:") {
                    self.error = Some((m, Instant::now()));
                } else {
                    self.info = Some((m, Instant::now()));
                }
            }
            // Waveforms for takes not drawn yet (a new take, or a song just opened).
            let dir = e.song_dir().map(|p| p.to_path_buf());
            if dir != self.take_peaks_for {
                self.take_peaks.clear();
                self.take_peaks_of.clear();
                self.take_peaks_for = dir;
            }
            // Deleted takes let go of their audio.
            self.take_peaks_of.retain(|&(tr, k), _| e.take_audio(tr, k).is_some());
            if let Some(song) = e.song() {
                for tr in &song.tracks {
                    for k in &tr.takes {
                        // Drawn from this very audio? A take's number is reused after a
                        // delete, and a new tone replaces its sound, so the id is not enough.
                        if let Some(a) = e.take_audio(tr.id, k.id)
                            && !self.take_peaks_of.get(&(tr.id, k.id)).is_some_and(|was| Arc::ptr_eq(was, a))
                        {
                            self.take_peaks.insert((tr.id, k.id), Arc::new(lanes::peaks(a)));
                            self.take_peaks_of.insert((tr.id, k.id), a.clone());
                        }
                    }
                }
            }
            let live = e.live_take();
            match (live, self.live_from) {
                (Some(n), Some((m, _))) if n == m => {}
                (Some(n), _) => {
                    // The writer opened a take: it began a round trip ago, or at the loop's
                    // start if the playhead just wrapped there.
                    let sr = e.song().map(|s| s.sample_rate).unwrap_or(48_000) as f64;
                    let now = self.transport.position() as f64 / sr;
                    let st = self.audio.status();
                    let rt = aquafire_studio_audio::Latency::for_buffer(st.buffer).round_trip_frames as f64 / sr;
                    let from = match e.loop_bars().zip(e.song()) {
                        Some(((a, _), s)) if (now - s.bar_to_s(a)).abs() < 0.5 => s.bar_to_s(a),
                        _ => (now - rt).max(0.0),
                    };
                    self.live_from = Some((n, from));
                }
                (None, _) => self.live_from = None,
            }
            self.snap = Snapshot {
                song: e.song().cloned(),
                song_dir: e.song_dir().map(|p| p.to_path_buf()),
                notes: e.notes.clone(),
                history: e
                    .history()
                    .iter()
                    .map(|c| (c.who, c.label.clone()))
                    .collect(),
                loop_bars: e.loop_bars(),
                comparing: e.comparing(),
                tone: ToneSnap {
                    tone: e.tone.tone.clone(),
                    rig: e.tone.rig.clone(),
                    amp: e.tone.amp.clone(),
                    pedal: e.tone.pedal.clone(),
                    problems: e.tone.problems.clone(),
                    album: e.tone.album().to_path_buf(),
                },
                tone_track: e.tone_track(),
                retoning: e.reamping_tracks(),
                live: e.live_tracks(),
                armed: e.armed(),
                recording: e.recording(),
                live_take: live,
                auditioning: e.auditioning(),
            };
        }
    }

    /// After a restart into a new build: once the song is open, put the playhead, loop and undo
    /// history back.
    fn apply_resume(&mut self) {
        if self.busy.is_some() {
            return;
        }
        let Some(r) = self.resume.take() else { return };
        let Ok(mut e) = self.engine.try_lock() else {
            self.resume = Some(r);
            return;
        };
        if r.song.is_some() && e.song_dir().map(|p| p.to_path_buf()) != r.song {
            return; // a different song opened (or none); nothing to put back
        }
        e.import_history(r.history);
        // The picked track and the Kit view, as they were.
        if let Some(id) = r.selected_track.filter(|id| e.song().is_some_and(|s| s.track(*id).is_some())) {
            self.selected_track = Some(id);
            self.roll.show(r.drum_editor.filter(|id| e.song().and_then(|s| s.track(*id)).is_some_and(|t| t.is_midi())));
            self.drums.kit_ui.part = r.kit_part;
            self.tab.show(r.tab_view.filter(|id| e.song().and_then(|s| s.track(*id)).is_some_and(tab_track)));
            self.pitch.show(r.pitch_view.filter(|id| e.song().and_then(|s| s.track(*id)).is_some_and(|t| !t.is_midi())));
            self.pitch.range = r.pitch_range.filter(|_| self.pitch.open.is_some());
        }
        if let Some((a, b)) = r.loop_bars {
            let _ = e.execute(Command::SetLoop { start_bar: a, end_bar: b }, Who::You);
        }
        if let Some(sr) = e.song().map(|s| s.sample_rate) {
            self.transport.locate((r.play_s.max(0.0) * sr as f64) as u64);
        }
    }

    /// Restarts into a new release build when one has landed and nothing is going on.
    fn maybe_update(&mut self, ctx: &egui::Context) {
        // A worker that hit a bug while holding the engine leaves the lock marked; without this
        // every `try_lock` after it would fail and the window would stop following the song.
        if self.engine.is_poisoned() {
            self.engine.clear_poison();
        }
        if ctx.input(|i| !i.events.is_empty() || i.pointer.any_down()) {
            self.last_input = Instant::now();
        }
        if !self.updater.ready() {
            if self.updater.pending() {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
            }
            return;
        }
        let idle = !self.transport.playing() && self.snap.recording.is_none() && self.busy.is_none() && !self.chat_busy() && self.resume.is_none() && self.last_input.elapsed() >= update::IDLE;
        if !idle {
            ctx.request_repaint_after(std::time::Duration::from_millis(500));
            return;
        }
        let r = {
            let Ok(e) = self.engine.try_lock() else { return };
            update::Resume {
                song: e.song_dir().map(|p| p.to_path_buf()),
                play_s: self.play_s(),
                loop_bars: if self.pitch.applied.is_some() { self.pitch.kept.flatten() } else { e.loop_bars() },
                pitch_range: self.pitch.range,
                mode: MODES.iter().position(|m| m.1 == self.mode).unwrap_or(0),
                chat_input: self.chat_input.clone(),
                history: e.export_history(),
                selected_track: self.selected_track,
                kit_view: self.kit_view_shows(),
                drum_editor: self.roll.open,
                tab_view: self.tab.open,
                pitch_view: self.pitch.open,
                kit_part: self.drums.kit_ui.part,
                ..Default::default()
            }
        };
        self.saved.store();
        self.chat.save(self.chat_for.as_deref());
        let err = self.updater.restart(r);
        log::error!("{err}");
        self.error = Some((format!("Update failed: {err}"), Instant::now()));
    }

    /// Moves the playhead to the next section's start, or back: to this section's start, or the
    /// previous one's if it's already there (within half a beat, so a double press while playing
    /// still goes back). Without sections it moves 4 bars.
    /// Repeat on or off; kept between runs.
    fn set_repeat(&mut self, on: bool) {
        self.transport.set_repeat(on);
        self.saved.repeat = on;
        self.saved.store();
    }

    fn jump_section(&mut self, forward: bool) {
        let Some(s) = self.snap.song.clone() else { return };
        let bar = s.s_to_bar(self.play_s());
        let half_beat = 0.5 / s.beats_per_bar.max(1) as f64;
        let mut starts: Vec<f64> = s.sections.iter().map(|x| x.start_bar).collect();
        if starts.is_empty() {
            starts = (0..=s.bar_count() / 4).map(|k| 1.0 + 4.0 * k as f64).collect();
        }
        starts.push(1.0);
        starts.sort_by(f64::total_cmp);
        starts.dedup_by(|a, b| aquafire_studio_model::same_line(*a, *b));
        let target = if forward {
            starts.iter().copied().find(|b| *b > bar + 1e-6)
        } else {
            // While playing, the playhead runs on; give it a little longer to count as "there".
            let slack = if self.transport.playing() { 1.0 / s.beats_per_bar.max(1) as f64 } else { half_beat };
            starts.iter().copied().rev().find(|b| *b < bar - slack).or(Some(0.0))
        };
        if let Some(b) = target {
            self.quick(Command::Locate { bar: b.into() });
        }
    }

    fn play_s(&self) -> f64 {
        let sr = self
            .snap
            .song
            .as_ref()
            .map(|s| s.sample_rate)
            .unwrap_or(48_000) as f64;
        self.transport.position() as f64 / sr
    }

    /// The drum track the editor is open on, if it is still a drum track of this song.
    /// Opens or closes the tuner. Open, the audio thread sends it the guitar input.
    fn tuner_show(&mut self, open: bool) {
        self.tuner_open = open;
        self.meters.listen_for_tuner(open);
        self.tuner_reading = None;
        if open {
            let rate = self.audio.status().sample_rate.max(1) as f32;
            self.tuner = Some(aquafire_studio_devices::tuner::Tuner::new(rate));
            // What was waiting in the ring is old.
            self.meters.drain_tuner(&mut self.tuner_buf);
        } else {
            self.tuner = None;
        }
    }

    /// Reads the pitch and draws the tuner panel under the title bar.
    fn tuner_ui(&mut self, ctx: &egui::Context) {
        if !self.tuner_open {
            return;
        }
        self.meters.drain_tuner(&mut self.tuner_buf);
        if let Some(tu) = self.tuner.as_mut() {
            self.tuner_reading = tu.feed(&self.tuner_buf);
        }
        let t = self.theme;
        let port = self.audio.guitar_port().map(aquafire_studio_audio::pretty);
        let v = tuner::View { t: &t, reading: self.tuner_reading, input: port.as_deref(), strings: &aquafire_studio_model::tab::STANDARD_TUNING };
        if tuner::show(ctx, self.tuner_at, &v) {
            self.tuner_show(false);
        }
        ctx.request_repaint_after(Duration::from_millis(30));
    }

    /// The track whose tab shows over the song area, if any.
    fn tab_track(&self) -> Option<u32> {
        let id = self.tab.open?;
        self.snap.song.as_deref()?.track(id).filter(|t| tab_track(t)).map(|t| t.id)
    }

    /// Opens (or, with None, closes) the Tab view; the drum editor gives way to it.
    fn tab_show(&mut self, track: Option<u32>) {
        if track.is_some() {
            self.roll.show(None);
            self.pitch.show(None);
        }
        self.tab.show(track);
    }

    fn tab_draw(&mut self, ui: Option<(&mut egui::Ui, Rect)>, ctx: &egui::Context, track: u32) {
        let Some(song) = self.snap.song.clone() else { return };
        let Some(tr) = song.track(track) else { return };
        let t = self.theme;
        let v = tab::View { t: &t, song: &song, track: tr, color: lanes::track_color(&t, tr), play_s: self.play_s(), playing: self.transport.playing(), loop_bars: self.snap.loop_bars };
        let acts = match ui {
            Some((ui, rect)) => tab::draw(ui, rect, &v, &mut self.tab),
            None => tab::keys(ctx, &mut self.tab),
        };
        for a in acts {
            match a {
                tab::Action::Locate(bar) => self.quick(Command::Locate { bar: bar.into() }),
                tab::Action::Close => self.tab.show(None),
            }
        }
    }

    /// The track the pitch editor shows: an audio track that is still there.
    fn pitch_track(&self) -> Option<u32> {
        let id = self.pitch.open?;
        self.snap.song.as_deref()?.track(id).filter(|t| !t.is_midi()).map(|t| t.id)
    }

    /// The pitch editor's own repeat goes round while the editor is open; the song's own loop
    /// is kept aside meanwhile and put back when the repeat goes or the editor closes.
    fn pitch_repeat(&mut self) {
        let want = self.pitch_track().and(self.pitch.range);
        if want == self.pitch.applied {
            return;
        }
        let Ok(mut e) = self.engine.try_lock() else { return };
        let dir = e.song_dir().map(|p| p.to_path_buf());
        if self.pitch.song != dir {
            // Another song: the repeat and the loop kept aside were the last song's.
            self.pitch.song = dir;
            if self.pitch.applied.is_some() || self.pitch.kept.is_some() {
                (self.pitch.applied, self.pitch.kept, self.pitch.range) = (None, None, None);
                return;
            }
        }
        if self.pitch.kept.is_none() {
            self.pitch.kept = Some(e.loop_bars());
        }
        let cmd = match want {
            Some((a, b)) => Command::SetLoop { start_bar: a, end_bar: b },
            None => match self.pitch.kept.take().flatten() {
                Some((a, b)) => Command::SetLoop { start_bar: a, end_bar: b },
                None => Command::ClearLoop,
            },
        };
        if let Err(err) = e.execute(cmd, Who::You) {
            // A repeat the song cannot take is dropped, not asked for again every frame.
            self.pitch.range = None;
            self.error = Some((err.to_string(), Instant::now()));
            return;
        }
        self.pitch.applied = want;
    }

    fn pitch_draw(&mut self, ui: &mut egui::Ui, rect: Rect, track: u32) {
        use std::hash::{Hash, Hasher};
        let Some(song) = self.snap.song.clone() else { return };
        let Some(tr) = song.track(track) else { return };
        // What it sings is asked of the engine again when the tuning or the clips change.
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!("{:?}{:?}", tr.tune, tr.clips()).hash(&mut h);
        let key = h.finish();
        if self.pitch.data.as_ref().map(|d| d.0) != Some(key)
            && let Ok(e) = self.engine.try_lock()
        {
            self.pitch.data = e.tune_view(track).map(|v| (key, v));
        }
        let t = self.theme;
        let v = pitch::View { t: &t, song: &song, track: tr, color: lanes::track_color(&t, tr), play_s: self.play_s(), playing: self.transport.playing(), loop_bars: self.snap.loop_bars };
        for a in pitch::draw(ui, rect, &v, &mut self.pitch) {
            match a {
                pitch::Action::Run(cmd) => self.quick(cmd),
                pitch::Action::Locate(bar) => self.quick(Command::Locate { bar: bar.into() }),
                pitch::Action::Close => self.pitch.show(None),
            }
        }
    }

    fn roll_track(&self) -> Option<u32> {
        let id = self.roll.open?;
        self.snap.song.as_deref()?.track(id).filter(|t| t.is_midi()).map(|t| t.id)
    }

    fn roll_actions(&mut self, track: u32, acts: Vec<roll::Action>) {
        for a in acts {
            match a {
                roll::Action::Run(cmd) => {
                    self.quick(cmd);
                    self.drums.scanned = None;
                }
                roll::Action::Hit(key, vel) => {
                    if let Ok(e) = self.engine.try_lock() {
                        // A keyboard's key is let go again; a drum just rings.
                        match e.player(track).filter(|_| e.song().and_then(|s| s.track(track)).is_some_and(|t| t.is_keys())) {
                            Some(p) => p.tap(key, vel, 280),
                            None => e.hit(track, key, vel),
                        }
                    }
                }
                roll::Action::Locate(bar) => self.quick(Command::Locate { bar: bar.into() }),
                roll::Action::Close => self.roll.show(None),
            }
        }
    }

    /// The drum editor's view of `track`, with the kit it plays.
    fn roll_draw(&mut self, ui: Option<(&mut egui::Ui, Rect)>, ctx: &egui::Context, track: u32) {
        let Some(song) = self.snap.song.clone() else { return };
        let Some(tr) = song.track(track) else { return };
        if self.drums.kits.is_empty() && self.drums.scanned.is_none() {
            self.drums.kits = aquafire_studio_plugins::find_kits(&aquafire_studio_plugins::kits_dir());
        }
        let kit = tr.midi.as_ref().and_then(|m| m.instrument.kit()).and_then(|kit| self.drums.kits.iter().find(|k| &k.file == kit).cloned());
        let t = self.theme;
        let album = self.snap.tone.album.clone();
        let v = roll::View { t: &t, song: &song, track: tr, kit: kit.as_ref(), color: lanes::track_color(&t, tr), play_s: self.play_s(), playing: self.transport.playing(), loop_bars: self.snap.loop_bars, album: &album };
        let acts = match ui {
            Some((ui, rect)) => roll::draw(ui, rect, &v, &mut self.roll),
            None => roll::keys(ctx, &v, &mut self.roll),
        };
        self.roll_actions(track, acts);
    }

    /// The Kit view's COMPARE keys: hold B for Before, D for the difference alone.
    fn kit_keys(&mut self, ctx: &egui::Context) {
        use aquafire_studio_engine::focus::Listen;
        if !self.kit_view_shows() {
            return;
        }
        let (b, d) = ctx.input(|i| (i.modifiers.is_none() && i.key_down(Key::B), i.modifiers.is_none() && i.key_down(Key::D)));
        let held = self.drums.kit_ui.key_hold;
        if let Some(now) = self.kit_cmp.focus.as_ref().map(|f| f.listen) {
            let want = if b { Some(Listen::Before) } else if d { Some(Listen::Difference) } else { None };
            match (want, held) {
                (Some(w), _) => {
                    if held.is_none() {
                        self.drums.kit_ui.key_hold = Some(now);
                    }
                    if now != w {
                        self.quick(Command::KitListen { to: Some(w.name().to_string()), matched: None });
                    }
                }
                (None, Some(back)) => {
                    self.drums.kit_ui.key_hold = None;
                    self.quick(Command::KitListen { to: Some(back.name().to_string()), matched: None });
                }
                _ => {}
            }
        } else {
            self.drums.kit_ui.key_hold = None;
            let live = b && self.transport.playing() && self.kit_cmp.has_before;
            if live != self.drums.kit_ui.key_before {
                self.drums.kit_ui.key_before = live;
                self.quick(Command::CompareKit { on: live, without: None, before: true });
            }
        }
    }

    fn hotkeys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if self.pitch_track().is_some() {
            // Drawn with its keys in the song area; the ones the song view also has come first.
            if let Some(song) = self.snap.song.clone() {
                let beat = (self.play_s() - song.bar1_offset_s) / song.beat_s();
                if let Some(to) = pitch::early_keys(ctx, &mut self.pitch, beat, song.beats_per_bar) {
                    let bar = (1.0 + to / song.beats_per_bar as f64).clamp(song.s_to_bar(0.0), song.s_to_bar(song.length_s));
                    self.quick(Command::Locate { bar: bar.into() });
                }
            }
        } else if let Some(id) = self.roll_track() {
            // The editor's keys come first and are taken, so the lanes' don't also fire.
            self.roll_draw(None, ctx, id);
        } else if self.tab_track().is_some() {
            // Drawn with its keys in the song area; T closes it again.
            if ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::T)) {
                self.tab.show(None);
            }
        } else {
            // T: the picked guitar track's tab.
            if ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::T))
                && let Some(id) = self.selected_track.filter(|id| self.snap.song.as_deref().and_then(|s| s.track(*id)).is_some_and(tab_track))
            {
                self.tab_show(Some(id));
            }
            self.kit_keys(ctx);
            // E: edit the picked drum or keyboard track's notes.
            if ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::E))
                && let Some(id) = self.selected_track.filter(|id| self.snap.song.as_deref().and_then(|s| s.track(*id)).is_some_and(|t| t.is_midi()))
            {
                self.tab.show(None);
                self.roll.show(Some(id));
            }
        }
        // Ctrl+O: the Songs panel. Ctrl+PgUp / PgDn: the song before / after on the album.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::O)) {
            self.songs_show(!self.songs.open);
        }
        let (up, down) = ctx.input_mut(|i| (i.consume_key(egui::Modifiers::COMMAND, Key::PageUp), i.consume_key(egui::Modifiers::COMMAND, Key::PageDown)));
        if up || down {
            self.step_song(down);
        }
        // U: the tuner, from anywhere.
        if ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::U)) {
            self.tuner_show(!self.tuner_open);
        }
        // "/" or Ctrl+K: talk to the assistant.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Slash) || i.consume_key(egui::Modifiers::COMMAND, Key::K)) {
            self.show_chat(true);
            ctx.memory_mut(|m| m.request_focus(chat::input_id()));
            return;
        }
        let (space, home, undo, l) = ctx.input(|i| {
            (
                i.key_pressed(Key::Space),
                i.key_pressed(Key::Home),
                i.modifiers.command && i.key_pressed(Key::Z),
                i.key_pressed(Key::L),
            )
        });
        if space {
            self.toggle_play();
        }
        if home {
            self.quick(Command::Locate { bar: 0.0.into() });
        }
        if ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::ArrowLeft)) {
            self.jump_section(false);
        }
        if ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::ArrowRight)) {
            self.jump_section(true);
        }
        if undo {
            self.undo();
        }
        if l && self.snap.loop_bars.is_some() {
            self.quick(Command::ClearLoop);
        }
        if ctx.input(|i| !i.modifiers.command && i.key_pressed(Key::C))
            && let Some(on) = self.snap.song.as_ref().map(|s| s.click.enabled)
        {
            self.quick(Command::SetClick { on: !on });
        }
        // Practice: A switches between hearing the part and practising without it; [ and ]
        // change the speed by 5%.
        if self.mode == Mode::Practice
            && let Some(p) = self.snap.song.as_ref().map(|s| s.practice.clone())
        {
            let (ab, slower, faster) = ctx.input(|i| (i.modifiers.is_none() && i.key_pressed(Key::A), i.key_pressed(Key::OpenBracket), i.key_pressed(Key::CloseBracket)));
            if ab && p.part.is_some() {
                self.quick(Command::ComparePart { on: !self.snap.comparing });
            }
            if slower || faster {
                let pct = (p.speed * 100.0 / 5.0).round() * 5.0 + if faster { 5.0 } else { -5.0 };
                self.quick(Command::SetSpeed { percent: pct.clamp(50.0, 100.0) });
            }
        }
        // Tone: 1–9 and 0 pick a block, B switches it on or off, M switches monitoring.
        if self.mode == Mode::Tone {
            const KEYS: [Key; 10] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9, Key::Num0];
            let picked = ctx.input(|i| KEYS.iter().position(|k| i.modifiers.is_none() && i.key_pressed(*k)));
            if let Some(n) = picked {
                self.tone_ui.pick(tone::BLOCKS[n]);
            }
            let kit = self.kit_view_shows();
            let (b, m) = ctx.input(|i| (!kit && i.modifiers.is_none() && i.key_pressed(Key::B), i.modifiers.is_none() && i.key_pressed(Key::M)));
            if b && let Some(path) = self.tone_ui.sel.on_path() {
                let on = self.tone_ui.sel.is_on(&self.snap.tone.tone);
                self.quick(Command::SetTone { path: path.into(), value: serde_json::json!(!on) });
            }
            if m {
                self.quick(Command::SetMonitor { on: Some(!self.snap.tone.rig.monitor), db: None });
            }
            // S stars what the selected block has loaded (Amp, Pedal, or the Cab slot the library loads into).
            if ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::S)) {
                let tn = &self.snap.tone.tone;
                let loaded = match self.tone_ui.sel {
                    tone::Block::Amp => tn.amp.model.clone(),
                    tone::Block::Pedal => tn.pedal.model.clone(),
                    tone::Block::Cab => if self.tone_ui.cab_slot == 1 { tn.cab.ir_b.clone() } else { tn.cab.ir.clone() },
                    _ => None,
                };
                if let Some(p) = loaded {
                    self.toggle_star(&p.display().to_string());
                }
            }
        }
        // Record: R records (or stops), 1–9 pick the armed track's takes as listed, M monitoring.
        if self.mode == Mode::Record {
            const KEYS: [Key; 9] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
            let (r, m, picked) = ctx.input(|i| {
                (
                    i.modifiers.is_none() && i.key_pressed(Key::R),
                    i.modifiers.is_none() && i.key_pressed(Key::M),
                    KEYS.iter().position(|k| i.modifiers.is_none() && i.key_pressed(*k)),
                )
            });
            if r {
                self.record();
            }
            if m {
                self.quick(Command::SetMonitor { on: Some(!self.snap.tone.rig.monitor), db: None });
            }
            if let Some(n) = picked
                && let Some(tr) = self.snap.song.as_ref().and_then(|s| record::takes_track(s, self.snap.recording, self.selected_track, self.snap.armed).cloned())
                && let Some(k) = record::listed_takes(&tr).get(n)
            {
                self.quick(Command::PickTake { track: tr.name.clone(), take: k.number });
            }
        }
        // Editing, as in Logic: Ctrl+T split at the playhead, Delete/Backspace remove, M mute.
        let (split, delete, mute, esc) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(Key::T),
                i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace),
                !matches!(self.mode, Mode::Tone | Mode::Record) && !i.modifiers.command && i.key_pressed(Key::M),
                i.key_pressed(Key::Escape),
            )
        });
        if split {
            self.clip_op(ClipOp::SplitAtPlayhead);
        }
        if delete {
            self.clip_op(ClipOp::Remove);
        }
        if mute {
            self.clip_op(ClipOp::ToggleMute);
        }
        if esc {
            if self.kit_cmp.focus.is_some() && self.kit_view_shows() {
                self.quick(Command::KitFocus { track: None, part: None, mic: None, on: false, solo: None });
            } else if self.selection.is_some() {
                self.selection = None;
            } else {
                self.selected_track = None;
                self.selected_group = None;
            }
        }
    }

    /// Runs a clip edit on the current selection.
    fn clip_op(&mut self, op: ClipOp) {
        let Some(song) = self.snap.song.clone() else {
            return;
        };
        let play_bar = song.s_to_bar(self.play_s());
        let Some(sel) = self.selection else {
            if let ClipOp::SplitAtPlayhead = op {
                // Nothing selected: split every track, like Logic with all regions selected.
                self.quick(Command::SplitClip {
                    track: "all".into(),
                    bar: play_bar.into(),
                });
            }
            return;
        };
        let Some(tr) = song.track(sel.track) else {
            return;
        };
        let name = if sel.is_range() && self.range_all_tracks {
            "all".to_string()
        } else {
            tr.name.clone()
        };
        let (a, b) = (song.s_to_bar(sel.a_s), song.s_to_bar(sel.b_s));
        let clip =
            aquafire_studio_model::clip_edit::at(tr.clips(), sel.a_s, 0.0).map(|i| tr.clips()[i].clone());
        if tr.is_midi() {
            // A MIDI track has notes, not clips: Delete removes the picked notes.
            if let (ClipOp::Remove, true) = (&op, sel.is_range()) {
                self.selection = None;
                self.quick(Command::ClearNotes { track: tr.name.clone(), from_bar: Some(song.s_to_bar(sel.a_s - 0.001)), to_bar: Some(song.s_to_bar(sel.b_s + 0.001)) });
            }
            return;
        }
        let cmd = match op {
            ClipOp::SplitAtPlayhead => Command::SplitClip {
                track: name,
                bar: play_bar.into(),
            },
            ClipOp::Remove if sel.is_range() => Command::CutRegion {
                track: name,
                start_bar: a.into(),
                end_bar: b.into(),
            },
            ClipOp::Remove => {
                self.selection = None;
                Command::DeleteClip {
                    track: name,
                    at_bar: a.into(),
                }
            }
            ClipOp::ToggleMute if sel.is_range() => {
                // Mute the range unless all of it is already muted.
                let all_muted = tr
                    .clips()
                    .iter()
                    .filter(|c| c.end_s() > sel.a_s && c.start_s < sel.b_s)
                    .all(|c| c.mute);
                Command::MuteRegion {
                    track: name,
                    start_bar: a.into(),
                    end_bar: b.into(),
                    on: !all_muted,
                }
            }
            ClipOp::ToggleMute => {
                let Some(c) = clip else { return };
                Command::MuteRegion {
                    track: name,
                    start_bar: (song.s_to_bar(c.start_s)).into(),
                    end_bar: (song.s_to_bar(c.end_s())).into(),
                    on: !c.mute,
                }
            }
            ClipOp::Exec(cmd) => cmd,
        };
        if matches!(cmd, Command::CutRegion { .. }) {
            self.selection = None;
        }
        self.quick(cmd);
    }

    fn toggle_play(&mut self) {
        if self.snap.song.is_none() {
            return;
        }
        self.quick(if self.transport.playing() || self.loading.play_waiting {
            Command::Stop
        } else {
            Command::Play
        });
    }

    /// Record pressed: shows Record mode (its count-in applies) and starts or stops recording.
    fn record(&mut self) {
        if self.snap.song.is_none() {
            return;
        }
        self.mode = Mode::Record;
        if let Ok(mut e) = self.engine.try_lock() {
            e.set_record_mode(true);
        }
        self.quick(Command::Record);
    }

    fn undo(&mut self) {
        if let Ok(mut e) = self.engine.try_lock() {
            e.undo();
        }
    }

    // ── Regions ─────────────────────────────────────────────────────────────────────────────

    fn title_bar(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let t = self.theme;
        ui.painter().rect_filled(rect, CornerRadius::ZERO, t.tb);
        ui.painter().line_segment([rect.left_bottom() - Vec2::new(0.0, 0.5), rect.right_bottom() - Vec2::new(0.0, 0.5)], Stroke::new(1.0, t.line));
        // Keeps the glitch count current while nothing else repaints.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        // Every item sits in one 48 px row centred in the bar (the transport well fills it).
        let row = Rect::from_center_size(rect.center(), Vec2::new(rect.width() - 20.0, HEADER_ROW_H));
        ui.scope_builder(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // Transport: small locate buttons around a large Play and Record.
            let small = Vec2::splat(30.0);
            let large = Vec2::new(46.0, 38.0);
            widgets::group(ui, &t, Vec2::new(6.0, 5.0), 4.0, |ui| {
                if widgets::icon_button(ui, &t, small, t.raised, t.text, widgets::Glyph::ToStart, "To the beginning (Home)").clicked() {
                    self.quick(Command::Locate { bar: 0.0.into() });
                }
                if widgets::icon_button(ui, &t, small, t.raised, t.text, widgets::Glyph::Back, "Previous section (←)\nThe start of this section, or the one before if you're already there").clicked() {
                    self.jump_section(false);
                }
                let playing = self.transport.playing();
                let waiting = self.loading.play_waiting;
                // Playing: held in with a green glyph. Waiting for the drums: the same, pulsing.
                let (fill, tip) = if playing {
                    (t.ok, "Stop (Space)")
                } else if waiting {
                    let now = ui.input(|i| i.time);
                    let k = 0.5 + 0.5 * (now * 4.0).sin() as f32;
                    (theme::mix(t.ok, t.b2, 0.25 + 0.5 * k), "Waiting for the drums to load: plays by itself once they are in.\nClick (or Space) to cancel.")
                } else {
                    (t.raised, "Play (Space)")
                };
                let play = widgets::icon_button(ui, &t, large, fill, t.text, widgets::Glyph::Play, tip);
                if playing {
                    // A faint green edge while it plays.
                    let p = ui.painter();
                    p.rect_stroke(play.rect, CornerRadius::same(4), Stroke::new(1.0, t.ok.gamma_multiply(0.35)), egui::StrokeKind::Inside);
                }
                if play.clicked() {
                    self.toggle_play();
                }
                let recording = self.snap.recording.is_some();
                // Recording: held in and red, pulsing once a second; armed: a bright red dot;
                // otherwise a dull one.
                let (fill, fg) = if recording {
                    let now = ui.input(|i| i.time);
                    let on = (now * 2.0).floor() as i64 % 2 == 0;
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    (if on { t.rec } else { theme::mix(t.rec, t.inp, 0.45) }, t.rec)
                } else if self.snap.armed.is_some() {
                    (t.raised, t.rec)
                } else {
                    (t.raised, theme::rgb(0xc4776f))
                };
                let tip = if recording { "Stop recording (R in Record mode)" } else if self.snap.armed.is_some() { "Record onto the armed track (R in Record mode)" } else { "Record: arm a track first (R on its header, or + Track in Record mode)" };
                if widgets::icon_button(ui, &t, large, fill, fg, widgets::Glyph::Record, tip).clicked() {
                    self.record();
                }
                if widgets::icon_button(ui, &t, small, t.raised, t.text, widgets::Glyph::Forward, "Next section (→)").clicked() {
                    self.jump_section(true);
                }
            });
            if let Some(s) = &self.snap.song {
                // Bar.beat with the time beside it, and the tempo: readouts with the CRT background.
                let p = self.play_s();
                let (bar, beat) = s.bar_beat(p);
                let pt = ui.painter().clone();
                let big = pt.layout_no_wrap(format!("{}.{}", bar.max(0), beat), fonts::mono(32.0), t.lt);
                let big_w = big.size().x.max(pt.layout_no_wrap("000.0".into(), fonts::mono(32.0), t.lt).size().x);
                let cap = fl::caps(&pt, "Bar.Beat", 10.0, t.dim);
                let time = pt.layout_no_wrap(format!("{}:{:04.1}", (p / 60.0) as u32, p % 60.0), fonts::mono(13.0), t.lt);
                let side_w = cap.size().x.max(pt.layout_no_wrap("00:00.0".into(), fonts::mono(13.0), t.lt).size().x);
                let (r, _) = widgets::lcd(ui, &t, Vec2::new(10.0 + big_w + 10.0 + side_w + 10.0, 42.0), true);
                pt.galley(Pos2::new(r.left() + 10.0, r.center().y - big.size().y / 2.0), big, t.lt);
                let x = r.left() + 10.0 + big_w + 10.0;
                let y = r.center().y - (cap.size().y + 2.0 + time.size().y) / 2.0;
                pt.galley(Pos2::new(x, y), cap.clone(), t.dim);
                pt.galley(Pos2::new(x, y + cap.size().y + 2.0), time, t.lt);
                let bpm = if (s.bpm * 100.0).fract().abs() < 1e-6 { format!("{:.2}", s.bpm) } else { format!("{:.3}", s.bpm) };
                widgets::readout_with(ui, &t, &format!("Tempo · {}/4", s.beats_per_bar), &bpm, t.lt, None, true, "The song's tempo in beats a minute, and its time signature");
                let on = s.click.enabled;
                let rep = self.transport.repeat();
                let (mut click, mut repeat, mut tuner) = (false, false, false);
                let mut click_db = None;
                widgets::group(ui, &t, Vec2::new(6.0, 5.0), 4.0, |ui| {
                    let b = widgets::caption_button(ui, &t, widgets::Icon::Click, "CLICK", on, if on { "Metronome is on (C) · right-click for its volume" } else { "Metronome is off (C) · right-click for its volume" });
                    click = b.clicked();
                    b.context_menu(|ui| {
                        ui.label(RichText::new("Click volume").font(fonts::ui(12.0)).color(t.dim));
                        let was = self.snap.song.as_ref().map_or(-6.0, |s| s.click.gain_db);
                        let mut db = was;
                        ui.spacing_mut().slider_width = 180.0;
                        let r = ui.add(egui::Slider::new(&mut db, -30.0..=6.0).step_by(0.5).suffix(" dB")).on_hover_text("How loud the metronome is in your ears; it is never in a bounce. Double-click for −6 dB.");
                        if r.double_clicked() {
                            db = -6.0;
                        }
                        if db != was {
                            click_db = Some(db);
                        }
                    });
                    repeat = widgets::caption_button(ui, &t, widgets::Icon::Repeat, "REPEAT", rep, "At the end of the song: on, play it again from the beginning; off, go back to the beginning and stop").clicked();
                    let b = widgets::caption_button(ui, &t, widgets::Icon::Tuner, "TUNER", self.tuner_open, "Tune the guitar (U)");
                    self.tuner_at = b.rect.center_bottom() + Vec2::new(0.0, 12.0);
                    tuner = b.clicked();
                });
                if click {
                    self.quick(Command::SetClick { on: !on });
                }
                if let Some(db) = click_db {
                    self.quick(Command::SetClickGain { db });
                }
                if repeat {
                    self.set_repeat(!rep);
                }
                if tuner {
                    self.tuner_show(!self.tuner_open);
                }
            } else {
                let b = widgets::group(ui, &t, Vec2::new(6.0, 5.0), 4.0, |ui| widgets::caption_button(ui, &t, widgets::Icon::Tuner, "TUNER", self.tuner_open, "Tune the guitar (U)"));
                self.tuner_at = b.rect.center_bottom() + Vec2::new(0.0, 12.0);
                if b.clicked() {
                    self.tuner_show(!self.tuner_open);
                }
            }
            // What is still loading: drum kits (Play waits for them) and a drum part rendering ahead.
            let ld = self.loading;
            if ld.kits > 0 || ld.rendering.is_some() {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                ui.add(egui::Spinner::new().size(16.0).color(if ld.kits > 0 { t.accent } else { t.dim }));
                if ld.kits > 0 {
                    let tip = "Loading the drum kit's samples (a big kit takes a minute the first time).\nPress Play now and it starts by itself once they are in.";
                    widgets::readout(ui, &t, "Drums", "loading", t.accent, tip);
                } else if let Some(p) = ld.rendering {
                    let tip = "Rendering the drum part ahead, so it plays as audio and nothing strains.\nThe live kit plays it meanwhile: you can play now.";
                    widgets::readout(ui, &t, "Drums", &format!("ready {:.0}%", p * 100.0), t.lt, tip);
                }
            }
            // Latency and glitches.
            let st = self.audio.status();
            if st.running {
                use aquafire_studio_audio::Latency;
                let l = Latency::for_buffer(st.buffer);
                let rt = Latency::ms(l.round_trip_frames, st.sample_rate);
                let tip = format!(
                    "Round trip, output jack to input jack: {rt:.1} ms ({} frames), {}.\nThis is what you feel when playing through Aquafire Studio, and what recordings are shifted back by.\nBuffer: {} frames ({:.2} ms). Change it in the Settings menu.",
                    l.round_trip_frames,
                    if l.measured { "measured with a loopback cable" } else { "estimated (measured only at 64 and 128 frames)" },
                    st.buffer,
                    Latency::ms(st.buffer, st.sample_rate),
                );
                let value = format!("{}{rt:.1} ms", if l.measured { "" } else { "≈" });
                // Glitches follow the latency, in the same readout.
                let g = st.xruns;
                let gcol = if g == 0 { t.ok } else { t.rec };
                let tip = format!(
                    "{tip}\n\nThe second number: {g} glitches, audio cycles that missed their deadline (xruns) since Aquafire Studio started or this was last reset. Each one is a click or a short gap.\n{} cycles at {} frames · slowest {} µs\nClick to reset the glitches.",
                    st.callbacks, st.buffer, st.max_callback_us
                );
                if widgets::readout_with(ui, &t, "Latency · xruns", &value, t.lt, Some((&g.to_string(), gcol)), true, &tip).clicked() {
                    self.audio.reset_counters();
                }
            } else {
                widgets::readout(ui, &t, "Audio", "off", t.rec, &st.error.unwrap_or_else(|| "Audio did not start".into()));
            }
            // App volume: what you hear only, never the mix or a bounce.
            let off = aquafire_studio_engine::render::VOLUME_OFF_DB;
            let db = self.transport.volume_db();
            let tip = "Aquafire Studio's output volume. It sets what you hear and nothing else: the song's mix, \
                       its meter and bounces are not affected.\nDrag or click to set · scroll for 1 dB steps · \
                       double-click for 0 dB.\nThe thin line under it is the level you are hearing.";
            let (_, edit) = widgets::volume_fader(ui, &t, "Volume", db, off, self.meter_peak * self.transport.volume_gain(), tip);
            if let Some(e) = edit {
                self.transport.set_volume_db(e.db);
                if e.done {
                    self.saved.volume_db = Some(self.transport.volume_db());
                    self.saved.store();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // A well only as tall as its buttons, not the whole row.
                let avail = ui.available_rect_before_wrap();
                let slot = Rect::from_center_size(avail.center(), Vec2::new(avail.width(), 32.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(slot).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                    widgets::group(ui, &t, Vec2::splat(4.0), 3.0, |ui| {
                        self.settings_pill(ui, &t);
                        self.devices_pill(ui, &t);
                        self.phones_pill(ui, &t);
                    });
                });
                // The album and the song, in a readout that opens the Songs panel, between
                // buttons for the song before and after on the album. Dropped when the
                // window is too narrow for it.
                let folder = self.song_folder();
                let place = folder.as_deref().and_then(|f| self.albums.place(f));
                let (album, name) = match &self.snap.song {
                    Some(s) => (place.map(|(a, _)| self.albums.albums[a].name.clone()).unwrap_or_else(|| s.album.clone()), s.name.clone()),
                    None => ("Songs".to_string(), "Choose a song".to_string()),
                };
                let count = place.map(|(a, _)| self.albums.albums[a].songs.len()).unwrap_or(0);
                let pt = ui.painter().clone();
                let cap_text = match place {
                    Some((_, i)) => format!("{album} · {} of {count}", i + 1),
                    None => album,
                };
                let cap = fl::caps(&pt, &cap_text, 10.0, t.dim);
                let name = pt.layout_no_wrap(format!("{name} ▾"), fonts::heading(14.0), t.lt);
                let w = cap.size().x.max(name.size().x) + 20.0;
                let small = Vec2::splat(30.0);
                if ui.available_width() > w + 2.0 * small.x + 18.0 {
                    let (mut next, mut prev) = (false, false);
                    ui.add_enabled_ui(place.is_some_and(|(_, i)| i + 1 < count), |ui| {
                        next = widgets::icon_button(ui, &t, small, t.raised, t.text, widgets::Glyph::Forward, "Next song on the album (Ctrl+PgDn)").clicked();
                    });
                    let (r, _) = widgets::lcd(ui, &t, Vec2::new(w, 42.0), false);
                    let resp = ui.interact(r, ui.scope_id().with("songs_readout"), egui::Sense::click()).on_hover_text("The album and the song. Click for every song and album, and to add a song from its stems (Ctrl+O)");
                    let y = r.center().y - (cap.size().y + 2.0 + name.size().y) / 2.0;
                    pt.galley(Pos2::new(r.left() + 10.0, y), cap.clone(), t.dim);
                    pt.galley(Pos2::new(r.left() + 10.0, y + cap.size().y + 2.0), name, if resp.hovered() || self.songs.open { t.bright } else { t.lt });
                    ui.add_enabled_ui(place.is_some_and(|(_, i)| i > 0), |ui| {
                        prev = widgets::icon_button(ui, &t, small, t.raised, t.text, widgets::Glyph::Back, "Previous song on the album (Ctrl+PgUp)").clicked();
                    });
                    self.songs.button = r;
                    self.songs.at = Pos2::new(rect.right() - 10.0, rect.bottom() + 6.0);
                    if resp.clicked() {
                        self.songs_show(!self.songs.open);
                    }
                    if next || prev {
                        self.step_song(next);
                    }
                }
            });
        });
    }

    /// The Settings button and its menu: the audio buffers and the UI scale.
    fn settings_pill(&mut self, ui: &mut egui::Ui, t: &Theme) {
        let resp = widgets::pill(ui, t, "Settings ▾").on_hover_text("Audio buffers and the size of the interface");
        egui::Popup::from_toggle_button_response(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(260.0).show(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 6.0);
            let cur = self.audio.status().buffer;
            ui.label(RichText::new(format!("Audio buffer now · {cur} frames ({:.1} ms)", cur as f64 / 48.0)).color(t.dim));
            // Low latency only where you play in; playback gets headroom.
            let (rec, play) = (self.rec_frames(), self.play_frames());
            for (label, tip, now, playback) in [
                ("Record & Sound", "Used in the Record and Sound tabs, while you play in: lower is less delay, but less headroom.", rec, false),
                ("Playback", "Used everywhere else: higher gives the drums, stems and tone room, so nothing glitches.", play, true),
            ] {
                ui.label(RichText::new(label).color(t.text)).on_hover_text(tip);
                ui.horizontal_wrapped(|ui| {
                    for b in BUFFER_CHOICES {
                        if widgets::menu_item(ui, t, now == b, b.to_string()).on_hover_text(format!("{b} frames ({:.1} ms)", b as f64 / 48.0)).clicked() {
                            if playback {
                                self.saved.play_buffer = Some(b);
                            } else {
                                self.saved.buffer = Some(b);
                            }
                            self.saved.store();
                            self.buffer_asked = None;
                        }
                    }
                });
            }
            if self.transport.playing() && cur != self.wanted_frames() {
                ui.label(RichText::new("Changes when playback stops.").color(t.dim));
            }
            ui.separator();
            ui.label(RichText::new(format!("UI scale {:.0}%", self.scale * 100.0)).color(t.dim));
            ui.horizontal(|ui| {
                for s in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
                    if widgets::menu_item(ui, t, (self.scale - s).abs() < 0.01, format!("{:.0}%", s * 100.0)).clicked() {
                        self.scale = s;
                        self.saved.scale = Some(s);
                        self.saved.store();
                        ui.ctx().set_zoom_factor(s);
                    }
                }
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let t = self.theme;
        ui.painter().rect_filled(rect, CornerRadius::ZERO, t.tb);
        ui.painter().line_segment(
            [rect.left_top() + Vec2::new(0.0, 0.5), rect.right_top() + Vec2::new(0.0, 0.5)],
            Stroke::new(1.0, t.line),
        );
        let st = self.audio.status();
        let audio = if st.running {
            let ms = st.buffer as f64 / st.sample_rate.max(1) as f64 * 1000.0;
            format!(
                "{} · {} kHz · {} frames ({:.1} ms){}",
                st.device,
                st.sample_rate / 1000,
                st.buffer,
                ms,
                if st.xruns > 0 {
                    format!(" · {} xruns", st.xruns)
                } else {
                    String::new()
                }
            )
        } else {
            format!(
                "No audio: {}",
                st.error.unwrap_or_else(|| "not started".into())
            )
        };
        let click = self
            .snap
            .song
            .as_ref()
            .map(|s| {
                if s.click.enabled {
                    "Click on"
                } else {
                    "Click off"
                }
            })
            .unwrap_or("");
        let rate_warn = match (&self.snap.song, st.running) {
            (Some(s), true) if s.sample_rate != st.sample_rate => format!(
                "· song is {} kHz, audio runs at {} kHz",
                s.sample_rate / 1000,
                st.sample_rate / 1000
            ),
            _ => String::new(),
        };
        let master = self
            .snap
            .song
            .as_ref()
            .map(|s| format!("Master {:+.0} dB", s.master_db))
            .unwrap_or_default();
        let update = if self.updater.pending() {
            if self.transport.playing() { "   ·   New build ready: restarts when playback stops" } else { "   ·   New build ready: restarting when idle" }
        } else if self.updated_at.is_some_and(|t| t.elapsed().as_secs() < 8) {
            "   ·   Updated to the new build"
        } else {
            ""
        };
        // Record: what is being written now, and how much more fits on the disk.
        let mut rec = String::new();
        if let (Some(id), Some(s)) = (self.snap.recording, &self.snap.song)
            && let Some(tr) = s.track(id)
        {
            match self.snap.live_take {
                Some(n) => rec = format!("● {} take {n} → audio/{}/take-{n}.wav + DI   ·   ", tr.name, tr.name),
                None => rec = format!("● {} armed, waiting for the count-in   ·   ", tr.name),
            }
        }
        if self.mode == Mode::Record
            && let Some(dir) = &self.snap.song_dir
        {
            if self.disk.is_none_or(|(at, _)| at.elapsed() > Duration::from_secs(5)) {
                let sr = self.snap.song.as_ref().map(|s| s.sample_rate).unwrap_or(48_000);
                self.disk = Some((Instant::now(), aquafire_studio_engine::record::minutes_left(dir, sr).map(|m| m / 60.0)));
            }
            if let Some((_, Some(h))) = self.disk {
                rec.push_str(&format!("Disk: {} of recording left   ·   ", if h >= 10.0 { format!("{h:.0} h") } else if h >= 1.0 { format!("{h:.1} h") } else { format!("{:.0} min", h * 60.0) }));
            }
        }
        let left = format!("{rec}{audio}   ·   {master}   ·   Snap: {}   ·   {click} {rate_warn}{update}", self.saved.snap.label());
        let p = ui.painter();
        let overs = self.transport.overs();
        let right = match (&self.error, &self.info) {
            (Some((e, at)), _) if at.elapsed() < Duration::from_secs(12) => (e.clone(), t.rec),
            (_, Some((m, at))) if at.elapsed() < Duration::from_secs(8) => (m.clone(), t.ok),
            _ if overs > 0 => (format!("limiter caught {overs} frames"), t.rec),
            _ => (
                format!(
                    "Assistant: {}",
                    match self.ai.backend {
                        aquafire_studio_ai::Backend::Claude => "Claude",
                        aquafire_studio_ai::Backend::Codex => "Codex",
                    }
                ),
                t.dim,
            ),
        };
        // Right to left: the message, the output meter, and the status readout taking the rest.
        let rg = p.layout_no_wrap(right.0, fonts::ui(12.0), right.1);
        let rw = rg.size().x.min(rect.width() * 0.4);
        let rx = rect.right() - 10.0 - rw;
        p.with_clip_rect(Rect::from_min_max(Pos2::new(rx, rect.top()), rect.max)).galley(Pos2::new(rx, rect.center().y - rg.size().y / 2.0), rg, right.1);
        // Output peak meter: 20 segments over 60 dB, the top three red.
        let meter = Rect::from_min_size(Pos2::new(rx - 10.0 - 139.0, rect.center().y - 4.0), Vec2::new(139.0, 8.0));
        let pk = self.meter_peak.clamp(0.0, 1.0);
        let db = if pk > 0.0 { 20.0 * pk.log10() } else { -60.0 };
        fl::meter(p, &t, meter, 20, ((db + 60.0) / 60.0).clamp(0.0, 1.0), 3);
        let strip = Rect::from_min_max(Pos2::new(rect.left() + 10.0, rect.center().y - 10.0), Pos2::new(meter.left() - 10.0, rect.center().y + 10.0));
        fl::lcd_at(p, &t, strip, false);
        let g = p.layout_no_wrap(left, fonts::ui(12.0), if st.running { t.lt } else { t.rec });
        p.with_clip_rect(strip.shrink2(Vec2::new(8.0, 0.0))).galley(Pos2::new(strip.left() + 8.0, strip.center().y - g.size().y / 2.0), g, t.lt);
    }

    /// The + Track popover (Record), at the top right of the song area.
    fn add_track_popover(&mut self, ctx: &egui::Context, song_rect: Rect) {
        let t = self.theme;
        let Some(form) = &mut self.add_track else { return };
        let song = self.snap.song.clone();
        let tone = self.snap.tone.rig.tone.clone().unwrap_or_else(|| "unsaved".into());
        let port = self.audio.guitar_port().map(|p| p.to_string()).unwrap_or_else(|| "Scarlett input 1 (guitar)".into());
        let mut add = None;
        let mut cancel = false;
        let w = 380.0;
        let pos = Pos2::new(song_rect.right() - w - 16.0, song_rect.top() + song.as_deref().map_or(lanes::HEADER_H, lanes::header_h) + 8.0);
        egui::Area::new(egui::Id::unique("add_track_popover")).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
            ui.set_width(w);
            widgets::card(ui, &t, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                widgets::card_title(ui, &t, "New track");
                if let Some(k) = widgets::segmented(ui, &t, &TRACK_KINDS.map(|k| k.0), form.kind, 22.0, true)
                    && k != form.kind
                {
                    // Keep a name the user typed; replace one we suggested.
                    let suggested = free_track_name(song.as_deref(), form.kind);
                    if form.name.trim().is_empty() || form.name == suggested {
                        form.name = free_track_name(song.as_deref(), k);
                    }
                    form.kind = k;
                }
                let field = ui.add(egui::TextEdit::singleline(&mut form.name).hint_text("Track name").desired_width(f32::INFINITY).font(fonts::ui(14.0)));
                let name = form.name.trim().to_string();
                let taken = song.as_deref().is_some_and(|s| s.tracks.iter().any(|x| x.name.eq_ignore_ascii_case(&name)));
                if taken {
                    ui.label(RichText::new(format!("There is already a track called “{name}”.")).font(fonts::ui(12.0)).color(t.rec));
                }
                let row = |ui: &mut egui::Ui, k: &str, v: &str| {
                    ui.horizontal(|ui| {
                        ui.add_sized(Vec2::new(64.0, 18.0), egui::Label::new(RichText::new(k).font(fonts::semi(12.0)).color(t.dim)));
                        ui.label(RichText::new(v).font(fonts::ui(13.0)).color(t.text));
                    });
                };
                let what = if form.kind == 0 { format!("{name} · the current tone ({tone})") } else { format!("the current tone ({tone})") };
                if form.kind == 3 {
                    row(ui, "Plays", "a DrumGizmo kit (CrocellKit when installed)");
                    row(ui, "Input", "the pads on screen, any MIDI keyboard or pads");
                    row(ui, "Saves", "the notes; the kit plays them");
                } else if form.kind >= 4 {
                    row(ui, "Plays", if form.kind == 4 { "a tonewheel organ through a rotary speaker" } else { "the OB-Xf polysynth (Surge XT, Odin 2 and Vitrum can be picked on its card)" });
                    row(ui, "Input", "the keyboard on screen, any MIDI keyboard");
                    row(ui, "Saves", "the notes, the sound and its controls");
                } else {
                    row(ui, "Input", &port);
                    row(ui, "Tone", &what);
                    row(ui, "Saves", "your tone + the clean DI");
                }
                let ok = !name.is_empty() && !taken;
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.horizontal(|ui| {
                    if widgets::pill(ui, &t, "Cancel").clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        cancel = true;
                    }
                    let b = ui.add_enabled_ui(ok, |ui| widgets::pill_accent(ui, &t, "Add and arm")).inner;
                    if ok && (b.clicked() || enter) {
                        add = Some((name.clone(), TRACK_KINDS[form.kind].1.to_string()));
                    }
                });
            });
        });
        if cancel {
            self.add_track = None;
        }
        if let Some((name, kind)) = add {
            self.add_track = None;
            self.quick(Command::AddTrack { name, kind: Some(kind) });
        }
    }

    fn inspector(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let t = self.theme;
        ui.painter().rect_filled(rect, egui::CornerRadius::ZERO, t.col);
        let mut actions = Vec::new();
        let mut clip_actions = Vec::new();
        let mut section_cmds = Vec::new();
        let mut tone_cmds = Vec::new();
        let mut rec_acts = Vec::new();
        let mut bounce_acts = Vec::new();
        let mut master_cmds: Vec<Command> = Vec::new();
        let mut track_acts = Vec::new();
        let mut drum_acts = Vec::new();
        let mut keys_acts = Vec::new();
        let mut drum_player = None;
        // Cards on top, the assistant below. The border drags freely (double-click resets); near a
        // card's bottom edge it clicks onto it, so a card isn't cut by a few pixels.
        let area = Rect::from_min_max(rect.min + Vec2::new(INSPECTOR_PAD, 8.0), rect.max - Vec2::splat(INSPECTOR_PAD));
        // The mode tabs head the column: they change only what's in it.
        let tabs = Rect::from_min_size(area.min, Vec2::new(area.width(), TABS_H + 8.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(tabs), |ui| {
            let sel = MODES.iter().position(|(_, m)| *m == self.mode).unwrap_or(0);
            if let Some(i) = widgets::tabs(ui, &t, &MODES.map(|m| m.0), sel, TABS_H) {
                if MODES[i].1 == Mode::Chat {
                    self.show_chat(true);
                } else {
                    self.mode = MODES[i].1;
                }
            }
        });
        let area = Rect::from_min_max(Pos2::new(area.left(), tabs.bottom() + TABS_GAP), area.max);
        let layout_id = ui.make_persistent_id("cards_layout");
        // Last frame's cards: content height and each card's bottom, from the content's top.
        let (content_h, bottoms): (f32, Vec<f32>) = ui.data(|d| d.get_temp(layout_id)).unwrap_or((f32::INFINITY, Vec::new()));
        // The Chat tab is the conversation over the whole column; no other tab shows it.
        if self.mode == Mode::Chat {
        // The producer's card heads the tab: the song, and the whole song or one track of it.
        let mut area = area;
        let mut about = String::new();
        let mut on_track = false;
        if let Some(song) = self.snap.song.clone() {
            self.producer.sync(self.snap.song_dir.as_deref(), &song, self.selected_track);
            if song.tracks.iter().any(producer::gradable) {
                let list_h = (area.height() * 0.42 - 150.0).max(120.0);
                let grading = self.busy.as_deref() == Some(GRADING);
                let top = ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| producer::panel(ui, &t, &song, list_h, grading, &mut self.producer));
                area.min.y = (top.response.rect.bottom() + 8.0).min(area.bottom() - 160.0);
                for a in top.inner {
                    match a {
                        producer::Action::Run(c) => self.quick(c),
                        producer::Action::Grade(c) => self.run(vec![(c, Who::You)], GRADING),
                        producer::Action::GradeAll(cs) => self.run(cs.into_iter().map(|c| (c, Who::You)).collect(), GRADING),
                        producer::Action::Locate(bar) => self.quick(Command::Locate { bar: bar.into() }),
                        producer::Action::Ask(q) => self.ask(q),
                        producer::Action::Pick(id) => self.producer.scope = id,
                    }
                }
            }
            about = self.producer.about(&song);
            on_track = self.producer.track(&song).is_some();
        }
        let suggestions: &[&str] = if self.snap.song.is_none() { &["Import a song", "What can you do?"] } else if on_track { &["Which take is best?", "What should I work on?", "Loop the weakest bars"] } else { &["Name the sections", "What's in the chorus?", "Loop the solo"] };
        let backend = match self.ai.backend {
            aquafire_studio_ai::Backend::Claude => format!("Claude · {}", self.ai.model.as_deref().map(aquafire_studio_ai::model_name).unwrap_or("default")),
            aquafire_studio_ai::Backend::Codex => "Codex (one-shot)".to_string(),
        };
        let queued: Vec<String> = self.chat_queue.iter().cloned().collect();
        let view = chat::View { t: &t, chat: &self.chat, busy: self.chat_busy(), queued: &queued, can_undo_last: self.can_undo_last_turn(), suggestions, about: &about, backend: &backend, model: (self.ai.backend == aquafire_studio_ai::Backend::Claude).then(|| self.ai.model.as_deref().unwrap_or_default()) };
        let chat_acts = chat::panel(ui, area, &view, &mut self.chat_input, true);
        for a in chat_acts {
            match a {
                chat::Action::Send(q) => self.ask(q),
                chat::Action::Stop => self.stop_chat(),
                chat::Action::Unqueue(i) => self.unqueue(Some(i)),
                chat::Action::NewChat => {
                    if !self.chat_busy() {
                        self.chat.archive(self.chat_for.as_deref());
                    }
                }
                chat::Action::UndoLast => self.undo_last_turn(),
                chat::Action::Copy(text) => copy_to_clipboard(ui.ctx(), text),
                chat::Action::Open(o) => self.show_chat(o),
                chat::Action::Model(m) => {
                    let _ = self.set_ai_model(&m);
                }
            }
        }
            if self.kit_was_showing && self.kit_cmp.focus.is_some() {
                self.quick(Command::KitFocus { track: None, part: None, mic: None, on: false, solo: None });
            }
            self.kit_was_showing = false;
            return;
        }
        let cards_rect = area;
        ui.ctx().data_mut(|d| d.remove::<Vec<Rect>>(widgets::card_rects_id()));
        // The Kit view's COMPARE bar stays put above the scrolling column.
        let mut cards_rect = cards_rect;
        let kit_shows = self.kit_view_shows();
        let keys_shows = self.snap.song.as_deref().is_some_and(|s| self.selected_track.and_then(|id| s.track(id)).is_some_and(|t| t.is_keys()));
        if kit_shows {
            let bar = Rect::from_min_max(cards_rect.min, Pos2::new(cards_rect.right() - 12.0, cards_rect.top() + kit::BAR_H));
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| plugin_scope(ui, |ui| self.kit_workbench(ui, true)));
            cards_rect.min.y += kit::BAR_H + 10.0;
        } else if self.kit_was_showing && self.kit_cmp.focus.is_some() {
            self.quick(Command::KitFocus { track: None, part: None, mic: None, on: false, solo: None });
        }
        self.kit_was_showing = kit_shows;
        let mut content_top = cards_rect.top();
        let viewport = ui.scope_builder(egui::UiBuilder::new().max_rect(cards_rect), |ui| {
            egui::ScrollArea::vertical().id_salt("inspector_cards").auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible).show(ui, |ui| {
                content_top = ui.min_rect().top();
                let o = self.bounce_opts();
                // One job per tab: a card shows in one tab only.
                let mode = self.mode;
                let (in_sound, arrange, mix) = (mode == Mode::Tone, mode == Mode::Arrange, mode == Mode::Mix);
                if let Some(song) = self.snap.song.as_deref()
                    && let Some(tr) = self.selected_track.and_then(|id| song.track(id))
                    && mode != Mode::Practice
                {
                    let file = self.engine.try_lock().ok().and_then(|e| e.audio(tr.id).map(|a| track::FileInfo { seconds: a.seconds(), channels: a.channels.len(), sample_rate: a.sample_rate }));
                    let tv = track::View {
                        t: &t,
                        song,
                        track: tr,
                        color: lanes::track_color(&t, tr),
                        file,
                        peaks: self.peaks.get(&tr.id).map(|p| p.as_slice()),
                        armed: self.snap.armed == Some(tr.id),
                        song_dir: self.snap.song_dir.as_deref(),
                        bounce_to: o.folder.as_ref().map(|f| format!("to {} · {}", bounce::short_path(f), o.format.label())),
                        bouncing: self.bouncing.running,
                        tab_open: self.tab.open == Some(tr.id),
                    };
                    track_acts = track::card_ui(ui, &tv, &mut self.track_ui);
                    ui.add_space(CARD_GAP);
                    // A keyboard track's own cards: its synth, sound and controls, its notes.
                    if let Some(aquafire_studio_model::Instrument::Keys { synth, sound, set }) = tr.midi.as_ref().map(|m| &m.instrument) {
                        let d = &mut self.drums;
                        if d.scanned.is_none_or(|at| at.elapsed().as_secs() >= 10) {
                            d.files = drums::midi_files(self.snap.song_dir.as_deref());
                            d.scanned = Some(Instant::now());
                        }
                        let player = self.engine.try_lock().ok().and_then(|e| e.player(tr.id).cloned()).or_else(|| d.player.clone().filter(|_| d.player_for == Some(tr.id)));
                        d.player = player.clone();
                        d.player_for = Some(tr.id);
                        let clock = self.transport.clock();
                        let sr = self.audio.status().sample_rate.max(1) as f64;
                        let lit = |key: u8| {
                            let last = player.as_ref().map_or(0, |p| p.last_hit(key));
                            if last == 0 || last > clock { 0.0 } else { (1.0 - (clock - last) as f64 / (0.25 * sr)).max(0.0) as f32 }
                        };
                        let status = player.as_ref().map(|p| p.status());
                        if self.transport.playing() {
                            ui.ctx().request_repaint();
                        } else if status == Some(aquafire_studio_engine::instrument::Status::Loading) || status.is_none() {
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                        }
                        let kv = keys::View {
                            t: &t,
                            track: tr,
                            color: lanes::track_color(&t, tr),
                            synth: *synth,
                            sound,
                            set,
                            status,
                            error: player.as_ref().map(|p| p.error()).unwrap_or_default(),
                            lit: &lit,
                            window_open: player.as_ref().is_some_and(|p| p.window_open()),
                            midi_files: &d.files,
                            midi_ports: self.audio.midi_ports(),
                            armed: self.snap.armed == Some(tr.id),
                            recording: self.snap.recording == Some(tr.id),
                            captured: self.rec_notes.len(),
                            notes_open: self.roll.open == Some(tr.id),
                            album: &self.snap.tone.album,
                        };
                        if in_sound || arrange {
                            keys_acts = plugin_scope(ui, |ui| keys::card_ui(ui, &kv, &mut d.keys_ui, in_sound));
                            ui.add_space(CARD_GAP);
                        }
                        drum_player = player;
                    } else if let Some(m) = &tr.midi {
                        let d = &mut self.drums;
                        if d.scanned.is_none_or(|at| at.elapsed().as_secs() >= 10) {
                            d.kits = aquafire_studio_plugins::find_kits(&aquafire_studio_plugins::kits_dir());
                            d.profiles = aquafire_studio_model::KitProfile::list(&self.snap.tone.album);
                            d.files = drums::midi_files(self.snap.song_dir.as_deref());
                            d.scanned = Some(Instant::now());
                        }
                        let player = self.engine.try_lock().ok().and_then(|e| e.player(tr.id).cloned()).or_else(|| d.player.clone().filter(|_| d.player_for == Some(tr.id)));
                        d.player = player.clone();
                        d.player_for = Some(tr.id);
                        let kit = m.instrument.kit().and_then(|f| d.kits.iter().find(|k| &k.file == f));
                        let clock = self.transport.clock();
                        let sr = self.audio.status().sample_rate.max(1) as f64;
                        let lit = |key: u8| {
                            let last = player.as_ref().map_or(0, |p| p.last_hit(key));
                            if last == 0 || last > clock { 0.0 } else { (1.0 - (clock - last) as f64 / (0.25 * sr)).max(0.0) as f32 }
                        };
                        let pads: Vec<drums::Pad> = kit
                            .map(drums::pads_of)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|(name, key)| {
                                let l = kit.map_or(0.0, |k| k.map.iter().filter(|(_, n)| *n == name).map(|(k, _)| lit(*k)).fold(0.0, f32::max));
                                drums::Pad { name, key, lit: l }
                            })
                            .collect();
                        let status = player.as_ref().map(|p| p.status());
                        if pads.iter().any(|p| p.lit > 0.0) {
                            ui.ctx().request_repaint();
                        } else if status == Some(aquafire_studio_engine::instrument::Status::Loading) || status.is_none() {
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                        }
                        let dv = drums::View {
                            t: &t,
                            track: tr,
                            color: lanes::track_color(&t, tr),
                            kit,
                            kits: &d.kits,
                            status,
                            error: player.as_ref().map(|p| p.error()).unwrap_or_default(),
                            pads,
                            window_open: player.as_ref().is_some_and(|p| p.window_open()),
                            midi_files: &d.files,
                            midi_ports: self.audio.midi_ports(),
                            armed: self.snap.armed == Some(tr.id),
                            recording: self.snap.recording == Some(tr.id),
                            kit_open: kit_shows,
                            notes_open: self.roll.open == Some(tr.id),
                        };
                        if in_sound || arrange {
                            drum_acts = drums::card_ui(ui, &dv, &mut d.ui, in_sound);
                            ui.add_space(CARD_GAP);
                        }
                        drum_player = player;
                    }
                    // The stack, in the order it is heard: the group's (when the group has
                    // one), then the track's own. Every kind of track has a tape machine and an EQ.
                    let range = self.selection.filter(|x| x.track == tr.id && x.is_range()).map(|x| (x.a_s, x.b_s)).or_else(|| self.snap.loop_bars.map(|(a, b)| (song.bar_to_s(a).max(0.0), song.bar_to_s(b))));
                    if in_sound {
                        let play_s = self.play_s();
                        let stem = self.engine.try_lock().ok().and_then(|e| e.audio(tr.id).cloned());
                        let src = tr.clips().iter().find(|c| !c.mute && play_s >= c.start_s && play_s < c.start_s + c.len_s).map(|c| tape::Src {
                            key: (tr.id, c.take),
                            at_s: c.src_s + (play_s - c.start_s),
                            gain: 10f32.powf(c.gain_db / 20.0),
                            audio: match c.take {
                                Some(k) => self.take_peaks_of.get(&(tr.id, k)),
                                None => stem.as_ref(),
                            },
                        });
                        let now = tape::Now { playing: self.transport.playing(), play_s, len_s: song.length_s, src };
                        let color = lanes::track_color(&t, tr);
                        let album = self.snap.tone.album.clone();
                        let mut own_cards = true;
                        // What a track made here records: the guitar amp, or a microphone.
                        if tr.source == aquafire_studio_model::Source::Recorded && tr.midi.is_none() {
                            let inputs = self.audio.inputs().len().clamp(1, 8) as u8;
                            widgets::card(ui, &t, |ui| {
                                ui.add_space(6.0);
                                for cmd in tone::input_row(ui, &t, &tr.name, tr.line_in, inputs) {
                                    track_acts.push(track::Action::Run(cmd));
                                }
                                if let Some(n) = tr.line_in {
                                    ui.label(RichText::new(format!("Input {n} as it is: no amp, cabinet or guitar effects. Arm it and set its level in Record.")).font(fonts::ui(12.0)).color(t.dim));
                                }
                                ui.add_space(4.0);
                            });
                            ui.add_space(CARD_GAP);
                        }
                        if tr.midi.is_none() {
                            if let Some(g) = song.group_of(tr).filter(|g| g.stack.is_some()) {
                                // The stack is the group's: none of it shows on the track.
                                let (cmds, show, open) = stack::under_group(ui, &t, song, g, tr, &mut self.stack_ui);
                                track_acts.extend(cmds.into_iter().map(track::Action::Run));
                                if open {
                                    track_acts.push(track::Action::ShowGroup(g.id));
                                }
                                own_cards = show;
                            } else {
                                for cmd in stack::header(ui, &t, song, stack::Of::Track(tr), &album, &mut self.stack_ui) {
                                    track_acts.push(track::Action::Run(cmd));
                                }
                            }
                            ui.add_space(CARD_GAP);
                        }
                        if own_cards {
                            for cmd in tape::card_ui(ui, &t, tr, color, &now) {
                                track_acts.push(track::Action::Run(cmd));
                            }
                            ui.add_space(CARD_GAP);
                            for cmd in eq::card_ui(ui, &t, tr, color, song.sample_rate, &mut self.eq_ui) {
                                track_acts.push(track::Action::Run(cmd));
                            }
                            ui.add_space(CARD_GAP);
                            let sv = strip::View { t: &t, song, track: tr, color, editing: self.rides_edit, range };
                            for a in strip::cards(ui, &sv, true) {
                                match a {
                                    strip::Action::Run(cmd) => track_acts.push(track::Action::Run(cmd)),
                                    strip::Action::Slow(cmd, label) => track_acts.push(track::Action::RunSlow(cmd, label)),
                                    strip::Action::Edit(on) => self.rides_edit = on,
                                    strip::Action::Notes => {
                                        self.roll.show(None);
                                        self.tab.show(None);
                                        self.pitch.show(Some(tr.id));
                                    }
                                }
                            }
                            ui.add_space(CARD_GAP);
                        }
                    }
                    // The level, the reverb send and the volume line (Mix).
                    if mix {
                        let sv = strip::View { t: &t, song, track: tr, color: lanes::track_color(&t, tr), editing: self.rides_edit, range };
                        for a in strip::cards(ui, &sv, false) {
                            match a {
                                strip::Action::Run(cmd) => track_acts.push(track::Action::Run(cmd)),
                                strip::Action::Slow(cmd, label) => track_acts.push(track::Action::RunSlow(cmd, label)),
                                strip::Action::Edit(on) => self.rides_edit = on,
                                strip::Action::Notes => {
                                    self.roll.show(None);
                                    self.tab.show(None);
                                    self.pitch.show(Some(tr.id));
                                }
                            }
                        }
                        ui.add_space(CARD_GAP);
                    }
                } else if let Some(song) = self.snap.song.as_deref()
                    && let Some(g) = self.selected_group.and_then(|id| song.group(id))
                    && mix
                {
                    let color = song.members(g.id).next().map(|tr| lanes::track_color(&t, tr)).unwrap_or(t.accent);
                    track_acts = track::group_card_ui(ui, &track::GroupView { t: &t, song, group: g, color }, &mut self.group_ui);
                    ui.add_space(CARD_GAP);
                } else if let Some(song) = self.snap.song.as_deref()
                    && let Some(g) = self.selected_group.and_then(|id| song.group(id))
                    && in_sound
                    && g.stack.is_some()
                    && let Some(like) = song.members(g.id).find(|m| m.midi.is_none())
                {
                    // The group's stack: its tape, EQ and compressor here, its tone below.
                    let color = lanes::track_color(&t, like);
                    let album = self.snap.tone.album.clone();
                    let now = tape::Now { playing: self.transport.playing(), play_s: self.play_s(), len_s: song.length_s, src: None };
                    for cmd in stack::header(ui, &t, song, stack::Of::Group(g), &album, &mut self.stack_ui) {
                        track_acts.push(track::Action::Run(cmd));
                    }
                    ui.add_space(CARD_GAP);
                    let gt = stack::stand_in(g, like);
                    ui.push_id(("group_stack", g.id), |ui| {
                        for cmd in tape::card_ui(ui, &t, &gt, color, &now) {
                            track_acts.push(track::Action::Run(cmd));
                        }
                        ui.add_space(CARD_GAP);
                        for cmd in eq::card_ui(ui, &t, &gt, color, song.sample_rate, &mut self.eq_ui) {
                            track_acts.push(track::Action::Run(cmd));
                        }
                        ui.add_space(CARD_GAP);
                        let sv = strip::View { t: &t, song, track: &gt, color, editing: false, range: None };
                        for a in strip::cards(ui, &sv, true) {
                            if let strip::Action::Run(cmd) = a {
                                track_acts.push(track::Action::Run(cmd));
                            }
                        }
                    });
                    ui.add_space(CARD_GAP);
                }
                if let (Some(sel), Some(song)) = (self.selection, self.snap.song.as_deref())
                    && arrange
                {
                    clip_actions = inspector::clip_card(ui, &t, song, sel, self.range_all_tracks);
                    ui.add_space(CARD_GAP);
                }
                match self.mode {
                    Mode::Arrange => {
                        let c = inspector::Ctx {
                            t: &t,
                            song: self.snap.song.as_deref(),
                            song_dir: self.snap.song_dir.as_deref(),
                            zips: &self.zips,
                            album_songs: &self.album_songs,
                            show_import_list: self.show_import,
                            notes: &self.snap.notes,
                            history: &self.snap.history,
                            peaks: &self.peaks,
                            busy: self.busy.as_deref(),
                        };
                        actions = inspector::arrange(ui, &c);
                    }
                    Mode::Practice => {
                        if let Some(song) = self.snap.song.as_deref() {
                            let counting = self.transport.counting_in().map(|f| (f / (60.0 / song.bpm_at(self.play_s()) * song.sample_rate as f64)).ceil() as u32);
                            let pv = inspector::PracticeView { song, play_s: self.play_s(), loop_bars: self.snap.loop_bars, comparing: self.snap.comparing, counting_in: counting };
                            section_cmds = inspector::practice_card(ui, &t, &pv);
                            if counting.is_some() {
                                ui.ctx().request_repaint();
                            }
                        } else {
                            inspector::later(ui, &t, "Practice", "M2", "Import or open a song first.");
                        }
                    }
                    // A drum track's sound is its kit: the Kit view, and no guitar tone.
                    Mode::Tone if kit_shows => plugin_scope(ui, |ui| self.kit_workbench(ui, false)),
                    // A keyboard track's sound is its Keys card above: no guitar tone.
                    Mode::Tone if keys_shows => {}
                    // A track whose tone is its group's shows none: it is on the group.
                    Mode::Tone if self.tone_on_group() => {}
                    // A track that records a microphone has no guitar tone.
                    Mode::Tone if self.snap.song.as_deref().is_some_and(|s| self.selected_track.and_then(|id| s.track(id)).is_some_and(|t| t.line_in.is_some())) => {}
                    Mode::Tone => plugin_scope(ui, |ui| self.tone_workbench(ui)),
                    Mode::Record => {
                        // The guitar's way in: its port, meters and monitoring.
                        let pt = theme::FL;
                        let rig = self.snap.tone.rig.clone();
                        let port = self.audio.guitar_port().map(str::to_string);
                        let line = self.audio.line().map(|(n, p)| (n, p.to_string())).filter(|(n, _)| self.transport.line_in() == *n);
                        let armed = self.snap.song.as_deref().and_then(|s| s.track(self.snap.armed?)).filter(|t| t.source == aquafire_studio_model::Source::Recorded && t.midi.is_none());
                        let port = line.as_ref().map(|(_, p)| p.clone()).or(port);
                        let iv = tone::InputView {
                            t: &pt,
                            rig: &rig,
                            line: armed.and_then(|t| t.line_in),
                            armed: armed.map(|t| t.name.as_str()),
                            inputs: self.audio.inputs().len().clamp(1, 8) as u8,
                            port: port.as_deref(),
                            running: self.meters.running(),
                            in_db: self.tone_in_db,
                            out_db: self.tone_out_db,
                            in_hold_db: self.tone_hold_db,
                            gate_open: self.meters.gate_open(),
                        };
                        tone_cmds = plugin_scope(ui, |ui| tone::input_card(ui, &iv));
                        ui.add_space(CARD_GAP);
                        if let Some(song) = self.snap.song.as_deref() {
                            let st = self.audio.status();
                            let l = aquafire_studio_audio::Latency::for_buffer(st.buffer);
                            let counting = self.transport.counting_in().map(|f| (f / (60.0 / song.bpm_at(self.play_s()) * song.sample_rate as f64)).ceil() as u32);
                            let rv = record::View {
                                t: &t,
                                song,
                                armed: self.snap.armed,
                                selected: self.selected_track,
                                recording: self.snap.recording,
                                live_take: self.snap.live_take,
                                play_s: self.play_s(),
                                loop_bars: self.snap.loop_bars,
                                counting_in: counting,
                                in_db: self.tone_in_db,
                                round_trip_ms: aquafire_studio_audio::Latency::ms(l.round_trip_frames, st.sample_rate.max(1)),
                                tone: &self.snap.tone.tone,
                                rig: &self.snap.tone.rig,
                                auditioning: self.snap.auditioning,
                            };
                            rec_acts = record::cards(ui, &rv);
                        } else {
                            inspector::later(ui, &t, "Record", "M3", "Import or open a song first.");
                        }
                    }
                    Mode::Chat => {}
                    Mode::Mix => {
                        let opts = self.bounce_opts();
                        if let Some(song) = self.snap.song.as_deref() {
                            let mv = master::View {
                                t: &t,
                                master_db: song.master_db,
                                master: &song.master,
                                sample_rate: song.sample_rate,
                                peak: self.meter_peak,
                                lufs: self.transport.lufs(),
                                reduction_db: self.meter_reduction,
                                squeeze_db: self.meter_squeeze,
                                playing: self.transport.playing(),
                            };
                            master_cmds = master::cards(ui, &mv, &mut self.master_eq_ui);
                            ui.add_space(CARD_GAP);
                            let bv = bounce::View {
                                t: &t,
                                opts: &opts,
                                song_rate: song.sample_rate,
                                loop_bars: self.snap.loop_bars,
                                running: self.bouncing.running.then(|| self.bouncing.progress.load(std::sync::atomic::Ordering::Relaxed) as f32 / 1000.0),
                                choosing: self.bouncing.choosing,
                                last: self.bouncing.last.as_ref(),
                            };
                            bounce_acts = bounce::card_ui(ui, &bv);
                            ui.add_space(CARD_GAP);
                        }
                        inspector::later(ui, &t, "Mix", "M4", "Plugin chains (CLAP, VST3, LV2) per track and the headphone mix.");
                    }
                }
            })
        });
        let out = viewport.inner;
        let view_r = out.inner_rect;
        let cards: Vec<Rect> = ui.ctx().data_mut(|d| d.remove_temp::<Vec<Rect>>(widgets::card_rects_id())).unwrap_or_default();
        let new_layout = (out.content_size.y, cards.iter().map(|c| c.bottom() - content_top).collect::<Vec<f32>>());
        if new_layout.0 != content_h || new_layout.1 != bottoms {
            ui.ctx().request_repaint();
        }
        ui.data_mut(|d| d.insert_temp(layout_id, new_layout));
        // A card cut by the top or bottom of the scrolled view gets its rounded corners and border
        // there, as if the view were the card's own edge.
        for (y, top) in [(view_r.top(), true), (view_r.bottom(), false)] {
            let Some(c) = cards.iter().find(|c| c.top() < y - 1.0 && c.bottom() > y + 1.0) else { continue };
            let edge = Rect::from_min_max(Pos2::new(c.left(), if top { y } else { c.top().max(view_r.top()) }), Pos2::new(c.right(), if top { c.bottom().min(view_r.bottom()) } else { y }));
            widgets::round_off(ui.painter(), edge, fl::R, top, t.col, t.line);
        }
        for cmd in section_cmds {
            self.quick(cmd);
        }
        for a in bounce_acts {
            self.bounce_action(a);
        }
        for a in keys_acts {
            match a {
                keys::Action::Run(cmd) => {
                    self.quick(cmd);
                    self.drums.scanned = None;
                }
                keys::Action::Edit(id) => {
                    if id.is_some() {
                        self.tab.show(None);
                        self.pitch.show(None);
                    }
                    self.roll.show(id)
                }
                keys::Action::Key(key, vel) => {
                    if let Some(p) = &drum_player {
                        p.key(key, vel);
                    }
                }
                keys::Action::OpenWindow => {
                    if let Some(p) = &drum_player
                        && let Err(e) = p.open_window()
                    {
                        self.error = Some((e, Instant::now()));
                    }
                }
                keys::Action::CloseWindow => {
                    if let Some(p) = &drum_player {
                        p.close_window();
                    }
                }
            }
        }
        for a in drum_acts {
            match a {
                drums::Action::Hit(key, vel) => {
                    if let Some(p) = &drum_player {
                        p.hit(key, vel);
                    }
                }
                drums::Action::Run(cmd) => {
                    self.quick(cmd);
                    // A new kit or new notes: look again soon.
                    self.drums.scanned = None;
                }
                drums::Action::OpenWindow => {
                    if let Some(p) = &drum_player
                        && let Err(e) = p.open_window()
                    {
                        self.error = Some((e, Instant::now()));
                    }
                }
                drums::Action::CloseWindow => {
                    if let Some(p) = &drum_player {
                        p.close_window();
                    }
                }
                drums::Action::Kit(open) => self.show_kit(open),
                drums::Action::Edit(id) => {
                    if id.is_some() {
                        self.tab.show(None);
                        self.pitch.show(None);
                    }
                    self.roll.show(id)
                }
            }
        }
        for a in track_acts {
            match a {
                track::Action::Run(cmd) => self.quick(cmd),
                track::Action::RunSlow(cmd, label) => self.run(vec![(cmd, Who::You)], label),
                track::Action::Close => {
                    self.selected_track = None;
                    self.selected_group = None;
                }
                track::Action::ShowGroup(id) => {
                    self.selected_track = None;
                    self.selected_group = Some(id);
                }
                track::Action::ShowTrack(id) => {
                    self.selected_group = None;
                    self.selected_track = Some(id);
                }
                track::Action::Bounce(id) => self.start_track_bounce(id),
                track::Action::Tab(id) => self.tab_show(id),
                track::Action::Open(dir) => self.bounce_action(bounce::Action::Open(dir)),
            }
        }
        for cmd in master_cmds {
            self.quick(cmd);
        }
        for a in rec_acts {
            match a {
                record::Action::Run(cmd) => self.quick(cmd),
                record::Action::Record => self.record(),
                record::Action::Stop => {
                    if self.transport.playing() {
                        self.quick(Command::Stop);
                    }
                }
                record::Action::ToTone => self.mode = Mode::Tone,
            }
        }
        for tone::InputAction::Run(cmd) in tone_cmds {
            self.quick(cmd);
        }
        for a in clip_actions {
            match a {
                inspector::ClipAction::Op(op) => self.clip_op(op),
                inspector::ClipAction::AllTracks(on) => self.range_all_tracks = on,
                inspector::ClipAction::Clear => self.selection = None,
            }
        }
        for a in actions {
            match a {
                inspector::Action::Exec(cmd) => {
                    let heavy = matches!(
                        cmd,
                        Command::ImportZip { .. } | Command::OpenSong { .. } | Command::AnalyzeSync
                    );
                    if heavy {
                        let label = match &cmd {
                            Command::ImportZip { .. } => "Importing and analysing…",
                            Command::OpenSong { .. } => "Opening the song…",
                            _ => "Analysing the drums…",
                        };
                        self.run(vec![(cmd, Who::You)], label);
                    } else {
                        self.quick(cmd);
                    }
                }
                inspector::Action::Undo => self.undo(),
                inspector::Action::ToggleImportList => {
                    self.show_import = !self.show_import;
                    if self.show_import {
                        self.zips = project::find_stem_zips(&project::default_stems_dir());
                    }
                }
                inspector::Action::Ask(q) => self.ask(q),
                inspector::Action::PlayBar1 => {
                    self.quick(Command::Locate { bar: 1.0.into() });
                    self.quick(Command::Play);
                }
            }
        }
    }
}

pub struct Shell {
    app: App,
}

impl eframe::App for Shell {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let app = &mut self.app;
        app.poll_jobs();
        app.refresh_extra();
        app.refresh_snapshot();
        app.pitch_repeat();
        app.follow_track_tone();
        // An armed track that records a microphone: its input is connected.
        let line = Some(app.transport.line_in()).filter(|n| *n > 0);
        if line != app.line_synced {
            app.line_synced = line;
            if let Err(e) = app.audio.set_line(line) {
                log::warn!("line input: {e}");
                app.info = Some((format!("Input {}: {e}", line.unwrap_or(0)), Instant::now()));
            }
        }
        app.follow_song_chat();
        app.meter_peak = (app.meter_peak * 0.85).max(app.transport.take_peak());
        app.meter_reduction = (app.meter_reduction * 0.9).max(app.transport.take_reduction_db());
        app.meter_squeeze = (app.meter_squeeze * 0.9).max(app.transport.take_squeeze_db());
        if matches!(app.mode, Mode::Tone | Mode::Record) {
            let to_db = |x: f32| if x > 1e-6 { 20.0 * x.log10() } else { -120.0 };
            let (mut i, o) = (to_db(app.meters.take_input()), to_db(app.meters.take_output()));
            if line.is_some() {
                i = to_db(app.transport.take_line_peak());
            }
            app.tone_in_db = (app.tone_in_db - 1.5).max(i);
            app.tone_out_db = (app.tone_out_db - 1.5).max(o);
            app.tone_hold_db = (app.tone_hold_db - 0.15).max(i);
            let (ai, ao) = app.meters.take_amp();
            app.tone_amp_db = ((app.tone_amp_db.0 - 1.5).max(to_db(ai)), (app.tone_amp_db.1 - 1.5).max(to_db(ao)));
            app.tone_squash_db = (app.tone_squash_db - 0.5).max(app.meters.take_compression()).max(0.0);
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        // Folded cards: the cards read and write the list in the context; it is kept with the settings.
        match ctx.data(|d| d.get_temp::<widgets::Folds>(widgets::folds_id())) {
            Some(f) if !app.folds_set => {
                if f != app.saved.folds {
                    app.saved.folds = f;
                    app.saved.store();
                }
            }
            _ => {
                ctx.data_mut(|d| d.insert_temp(widgets::folds_id(), app.saved.folds.clone()));
                app.folds_set = false;
            }
        }
        app.hotkeys(&ctx);
        app.tuner_ui(&ctx);
        app.songs_ui(&ctx);
        app.apply_resume();
        app.maybe_update(&ctx);

        let t = app.theme;
        let full = ui.max_rect();
        ui.painter().rect_filled(full, CornerRadius::ZERO, t.bg);
        let title = Rect::from_min_size(full.min, Vec2::new(full.width(), TITLE_H));
        let status = Rect::from_min_max(Pos2::new(full.left(), full.bottom() - STATUS_H), full.max);
        let main = Rect::from_min_max(
            Pos2::new(full.left(), title.bottom()),
            Pos2::new(full.right(), status.top()),
        );
        let song_w = app
            .saved
            .song_w
            .unwrap_or_else(|| SONG_W.min(main.width() * 0.62))
            .min(main.width() - INSPECTOR_W_MIN)
            .max(SONG_W_MIN);
        // The lanes keep the inspector's own padding from the title bar above and the status bar
        // below, so both columns start and end on the same lines.
        let song_rect = Rect::from_min_size(main.min, Vec2::new(song_w, main.height()));
        let insp_rect = Rect::from_min_max(Pos2::new(song_rect.right(), main.top()), main.max);

        // The divider between the song area and the inspector. It's laid out after both sides
        // (below), so it wins the pointer where it overlaps the lanes.
        let divider = Rect::from_center_size(
            Pos2::new(song_rect.right(), main.center().y),
            Vec2::new(DIVIDER_HIT_W, main.height()),
        );

        app.title_bar(ui, title);
        // The song area always shows the tracks the same way; the modes only change the
        // right-hand column.
        if let Some(id) = app.pitch_track() {
            app.pitch_draw(&mut *ui, song_rect, id);
        } else if let Some(id) = app.roll_track() {
            app.roll_draw(Some((&mut *ui, song_rect)), &ctx, id);
        } else if let Some(id) = app.tab_track() {
            app.tab_draw(Some((&mut *ui, song_rect)), &ctx, id);
        } else if let Some(song) = app.snap.song.clone() {
            let v = lanes::View {
                t: &t,
                song: &song,
                peaks: &app.peaks,
                play_s: app.play_s(),
                loop_bars: app.snap.loop_bars,
                snap: app.saved.snap,
                analysed: song.sync.as_ref().map(|r| r.analysed_track),
                show_bar1: true,
                selection: app.selection,
                selected_track: app.selected_track,
                selected_group: app.selected_group,
                rides_edit: app.selected_track.filter(|_| app.rides_edit),
                live_notes: &app.rec_notes,
                take_peaks: &app.take_peaks,
                rendered: &app.rendering.iter().map(|(id, p, done)| (*id, *p, done.map_or(1.0, |t| 1.0 - (t.elapsed().as_secs_f32() / RENDER_FADE.as_secs_f32()).min(1.0)))).collect::<Vec<_>>(),
                rec: Some(lanes::RecView {
                    armed: app.snap.armed,
                    recording: app.snap.recording,
                    live: app.live_from.map(|(n, from)| (from, n)),
                }),
            };
            let acts = lanes::draw(ui, song_rect, &v);
            for a in acts {
                match a {
                    lanes::Action::Locate(bar) => app.quick(Command::Locate { bar: bar.into() }),
                    lanes::Action::Scrub(at) => app.transport.scrub_to((at.max(0.0) * song.sample_rate as f64) as u64),
                    lanes::Action::ScrubEnd(at) => app.transport.end_scrub((at.max(0.0) * song.sample_rate as f64) as u64),
                    lanes::Action::LoopSection(name) => app.quick(Command::LoopSection { name, to: None }),
                    lanes::Action::Loop(a, z) => app.quick(Command::SetLoop { start_bar: a, end_bar: z }),
                    lanes::Action::SetSnap(sn) => {
                        app.saved.snap = sn;
                        app.saved.store();
                    }
                    lanes::Action::Run(cmd @ Command::Harmonize { .. }) => app.run(vec![(cmd, Who::You)], "Singing the harmony…"),
                    lanes::Action::Run(cmd) => app.quick(cmd),
                    lanes::Action::Mute(track, on) => app.quick(Command::SetMute { track, on }),
                    lanes::Action::Gain(track, db) => app.quick(Command::SetGain { track, db }),
                    lanes::Action::Pan(track, pan) => app.quick(Command::SetPan { track, pan }),
                    lanes::Action::Solo(track, on) => app.quick(Command::SetSolo { track, on }),
                    lanes::Action::Select(sel) => app.selection = sel,
                    lanes::Action::EditNotes(id) => {
                        app.tab.show(None);
                        app.roll.show(Some(id));
                    }
                    lanes::Action::SelectTrack(id) => {
                        app.selected_group = None;
                        // A click always picks it (Esc or the card's ✕ closes): a second click must not drop it.
                        app.selected_track = Some(id);
                    }
                    lanes::Action::SelectGroup(id) => {
                        app.selected_track = None;
                        app.selected_group = if app.selected_group == Some(id) { None } else { Some(id) };
                    }
                    lanes::Action::Arm(track) => app.quick(Command::Arm { track }),
                    lanes::Action::PickTake { track, take } => app.quick(Command::PickTake { track, take }),
                    lanes::Action::AddTrack => {
                        if app.add_track.is_none() {
                            app.add_track = Some(AddTrackForm { kind: 0, name: free_track_name(Some(&song), 0) });
                        } else {
                            app.add_track = None;
                        }
                    }
                    lanes::Action::Trim {
                        track,
                        at_s,
                        start_s,
                        end_s,
                    } => app.quick(Command::TrimClip {
                        track,
                        at_bar: song.s_to_bar(at_s).into(),
                        start_bar: start_s.map(|x| song.s_to_bar(x).into()),
                        end_bar: end_s.map(|x| song.s_to_bar(x).into()),
                    }),
                }
            }
        } else {
            let p = ui.painter();
            p.text(
                song_rect.center() - Vec2::new(0.0, 20.0),
                egui::Align2::CENTER_CENTER,
                "No song open",
                fonts::heading(22.0),
                t.bright,
            );
            p.text(
                song_rect.center() + Vec2::new(0.0, 14.0),
                egui::Align2::CENTER_CENTER,
                app.busy.clone().unwrap_or_else(|| {
                    "Choose a stem zip in the Import card, or ask Aquafire Studio.".into()
                }),
                fonts::ui(14.0),
                t.dim,
            );
        }
        app.add_track_popover(ui.ctx(), song_rect);
        app.inspector(ui, insp_rect);
        let r = ui
            .interact(
                divider,
                ui.make_persistent_id("song_divider"),
                egui::Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        if r.dragged() {
            app.saved.song_w = Some(
                (song_w + r.drag_delta().x)
                    .clamp(SONG_W_MIN, (main.width() - INSPECTOR_W_MIN).max(SONG_W_MIN)),
            );
            ctx.request_repaint();
        }
        if r.drag_stopped() {
            app.saved.store();
        }
        if r.double_clicked() {
            app.saved.song_w = None;
            app.saved.store();
        }
        // A hairline between the two, with a small bevelled grip; both light up under the pointer.
        {
            let x = song_rect.right().round();
            let hot = r.hovered() || r.dragged();
            let p = ui.painter();
            p.rect_filled(Rect::from_min_max(Pos2::new(x - 1.0, main.top()), Pos2::new(x, main.bottom())), CornerRadius::ZERO, if hot { t.accent } else { t.line });
            let grip = Rect::from_center_size(Pos2::new(x - 0.5, main.center().y), Vec2::new(7.0, 46.0));
            fl::button(p, &t, grip, 3.0, if r.dragged() { fl::Face::On } else { fl::Face::Up }, hot);
            for k in -2..=2 {
                let y = grip.center().y + k as f32 * 6.0;
                p.rect_filled(Rect::from_min_max(Pos2::new(grip.left() + 2.0, y - 1.0), Pos2::new(grip.right() - 2.0, y)), CornerRadius::ZERO, if hot { t.accent } else { t.lo });
                p.rect_filled(Rect::from_min_max(Pos2::new(grip.left() + 2.0, y), Pos2::new(grip.right() - 2.0, y + 1.0)), CornerRadius::ZERO, egui::Color32::from_white_alpha(46));
            }
        }
        app.status_bar(ui, status);

        if app.snap.recording.is_some() {
            // The recording ends a moment after Stop; keep polling until its tail is in.
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if app.kit_cmp.focus.is_some() {
            // The loop's place and the measurement, as they move.
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if app.kit_view_shows() && (app.kit_cmp.status == "making" || app.kit_cmp.shares.is_none()) {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        if app.transport.playing() || app.busy.is_some() || app.chat_busy() {
            // ~60 fps is plenty for a moving playhead; redrawing at the monitor's full rate
            // (144 Hz on the M32U) only competes with the audio threads.
            ctx.request_repaint_after(Duration::from_millis(16));
        } else {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn on_exit(&mut self) {
        self.app.transport.set_playing(false);
    }
}

/// egui's own widgets (menus, text fields, scroll bars) in a palette: `radius` for their corners.
fn visuals(t: &Theme, radius: u8, field: egui::Color32) -> egui::Visuals {
    let mut v = egui::Visuals::dark();
    v.panel_fill = t.bg;
    v.window_fill = t.panel;
    v.window_stroke = Stroke::new(1.0, t.line);
    v.extreme_bg_color = field;
    v.faint_bg_color = t.panel;
    v.override_text_color = Some(t.text);
    v.selection.bg_fill = t.accent.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, t.accent);
    v.hyperlink_color = t.accent;
    let w = &mut v.widgets;
    for (wv, fill) in [
        (&mut w.noninteractive, t.panel),
        (&mut w.inactive, t.raised),
        (&mut w.hovered, theme::mix(t.raised, t.bright, 0.08)),
        (&mut w.active, theme::mix(t.raised, t.bright, 0.15)),
        (&mut w.open, t.raised),
    ] {
        wv.bg_fill = fill;
        wv.weak_bg_fill = fill;
        wv.bg_stroke = Stroke::new(1.0, t.line);
        wv.fg_stroke = Stroke::new(1.0, t.text);
        wv.corner_radius = CornerRadius::same(radius);
    }
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    v.popup_shadow = egui::epaint::Shadow::NONE;
    v.window_shadow = egui::epaint::Shadow::NONE;
    v
}

fn apply_visuals(ctx: &egui::Context, t: &Theme) {
    let mut v = visuals(t, fl::R as u8, t.inp);
    v.window_corner_radius = CornerRadius::same(fl::R as u8);
    v.menu_corner_radius = CornerRadius::same(fl::R as u8);
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 3], blur: 10, spread: 0, color: egui::Color32::from_black_alpha(90) };
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.button_padding = Vec2::new(10.0, 4.0);
        // Scrollbars (inspector cards, chat): thicker, and kept clear of the content.
        s.spacing.scroll = egui::style::ScrollStyle {
            bar_width: 10.0,
            bar_inner_margin: 6.0,
            bar_outer_margin: 2.0,
            ..egui::style::ScrollStyle::solid()
        };
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.interaction.selectable_labels = false;
    });
}

/// Draws a plugin (the Tone workbench, the Kit view) with the look it was designed with: its
/// own palette, typefaces and controls, on a dark panel inside the column. Returns the
/// panel's rect.
fn plugin_scope<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let _hw = hw::Guard::new();
    add(ui)
}

/// Opens the Aquafire Studio window.
pub fn run() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Aquafire Studio")
            .with_app_id("aquafire-studio")
            .with_inner_size([1707.0 * 1.5, 1920.0 * 1.5])
            .with_min_inner_size([900.0, 700.0]),
        ..Default::default()
    };
    eframe::run_native(
        "aquafire-studio",
        opts,
        Box::new(|cc| Ok(Box::new(Shell { app: App::new(cc) }))),
    )
}

/// The Drums card's state: the installed kits and MIDI files (looked for every few seconds
/// while it shows), and the last player seen (for frames where the engine is busy).
#[derive(Default)]
struct Drums {
    ui: drums::State,
    keys_ui: keys::State,
    kit_ui: kit::State,
    kits: Vec<aquafire_studio_plugins::Kit>,
    profiles: Vec<aquafire_studio_model::KitProfile>,
    files: Vec<std::path::PathBuf>,
    scanned: Option<Instant>,
    player: Option<std::sync::Arc<aquafire_studio_engine::instrument::Player>>,
    player_for: Option<u32>,
}

/// Tracks that can carry a tab: guitar parts that are audio.
fn tab_track(t: &aquafire_studio_model::Track) -> bool {
    t.role == aquafire_studio_model::Role::Guitar && !t.is_midi()
}

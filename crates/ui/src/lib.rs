//! The STAR/FIRE window, built to docs/design/BASELINE.md (LG SDQHD geometry).
//!
//! ```text
//! ┌ title bar 76 ─ STAR/FIRE · modes · transport · song · BPM · theme ───────────────┐
//! ├ command bar 76 ─ ✦ Tell STAR/FIRE what you want…  · suggestions ─────────────────┤
//! │ song area (1028)                         │ inspector (rest)                       │
//! │  section map 260 │ one column per track  │  cards for the current mode            │
//! ├ status bar 36 ─ device · rate · buffer · snap · click · assistant ────────────────┤
//! ```
//!
//! Threads: the UI thread draws and runs quick commands; imports, analysis and assistant
//! requests run on worker threads that lock the engine. The audio thread only reads the
//! engine's lock-free render snapshot and transport.

mod bounce;
mod chat;
mod fonts;
mod inspector;
mod lanes;
mod record;
mod t3k;
mod theme;
mod tone;
mod track;
mod update;
mod widgets;

use eframe::egui::{self, CornerRadius, Key, Pos2, Rect, RichText, Stroke, Vec2};
use starfire_engine::{Command, Engine, Who, render::Transport};
use starfire_model::Song;
use starfire_project::{self as project, StemZip};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use theme::{Choice, Theme};

const TITLE_H: f32 = 76.0;
/// Height of the row everything in the title bar is centred in.
const HEADER_ROW_H: f32 = 48.0;
const STATUS_H: f32 = 36.0;
const SONG_W: f32 = 1028.0;
/// Limits for dragging the divider: the song area keeps the section map plus a track or so,
/// the inspector keeps enough room for its cards.
const SONG_W_MIN: f32 = 420.0;
const INSPECTOR_W_MIN: f32 = 380.0;
/// The assistant panel's smallest height, the cards' smallest height above it, and the gap.
const CHAT_H_MIN: f32 = 160.0;
const CARDS_H_MIN: f32 = 160.0;
/// How close the cards/assistant border must come to a card's bottom edge to click onto it.
const SNAP_PX: f32 = 18.0;
const CHAT_GAP: f32 = 14.0;
const DIVIDER_HIT_W: f32 = 14.0;
/// Padding inside the inspector column; also the gap between the lanes and the status bar.
const INSPECTOR_PAD: f32 = 18.0;
/// Default period requested from PipeWire: 128 frames (2.67 ms, about 6.2 ms round trip).
/// It is clean only with `api.alsa.auto-link = false` on the Scarlett's pro-audio nodes
/// (~/.config/wireplumber/wireplumber.conf.d/60-scarlett-pro-audio.conf). With PipeWire's
/// stock auto-link, the loopback test glitches 30–75 times per 10 s below 512 frames
/// (measured 2026-11-21).
const DEFAULT_FRAMES: u32 = 128;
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
}

const MODES: [(&str, Mode); 5] = [
    ("Arrange", Mode::Arrange),
    ("Practice", Mode::Practice),
    ("Tone", Mode::Tone),
    ("Record", Mode::Record),
    ("Mix", Mode::Mix),
];

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct Saved {
    last_song: Option<PathBuf>,
    /// "System" or a bundled theme name.
    theme: Option<String>,
    scale: Option<f32>,
    /// Audio buffer in frames.
    buffer: Option<u32>,
    /// App (listening) volume in dB.
    volume_db: Option<f32>,
    /// Width of the song area, set by dragging the divider (logical px).
    song_w: Option<f32>,
    /// Most height the cards above the assistant may take (logical px); the border snaps to the
    /// nearest card edge below it. `None`: 45% of the column.
    #[serde(default)]
    cards_h: Option<f32>,
    /// What dragged section borders and splits snap to (default: the beat).
    #[serde(default)]
    snap: starfire_model::Snap,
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
    base.join("starfire").join("state.json")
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

const TRACK_KINDS: [(&str, &str); 3] = [("Guitar", "guitar"), ("Bass", "bass"), ("Vocal", "vocal")];

/// A name for a new track of this kind that the song doesn't use yet.
fn free_track_name(song: Option<&Song>, kind: usize) -> String {
    let taken = |n: &str| song.is_some_and(|s| s.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(n)));
    let base: &[&str] = match kind {
        0 => &["Rhythm L", "Rhythm R", "Lead"],
        1 => &["Bass"],
        _ => &["Vocal"],
    };
    if let Some(n) = base.iter().find(|n| !taken(n)) {
        return n.to_string();
    }
    let stem = TRACK_KINDS[kind.min(2)].0;
    (2..).map(|k| format!("{stem} {k}")).find(|n| !taken(n)).unwrap()
}

/// The guitar rig as the Tone mode shows it.
#[derive(Default)]
struct ToneSnap {
    tone: starfire_model::tone::Tone,
    rig: starfire_model::tone::Rig,
    amp: Option<starfire_devices::CaptureInfo>,
    pedal: Option<starfire_devices::CaptureInfo>,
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
    base.join("starfire").join("ai-log.md")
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
/// text available after STAR/FIRE closes; egui's own clipboard is the fallback.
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
    /// Results of a batch of commands; `peaks` is set when a different song was loaded.
    /// `from_ai` marks the assistant's batch (its results go on the reply card).
    Commands {
        results: Vec<Result<String, String>>,
        peaks: Option<(PathBuf, PeakMap)>,
        from_ai: bool,
    },
    /// The one-shot (Codex) assistant's reply.
    Ai(Result<starfire_ai::Reply, String>),
    /// Something the chat assistant did, as it happens.
    ChatEvent(starfire_ai::chat::Event),
    /// The chat assistant's turn ended.
    ChatEnded(Result<starfire_ai::chat::Finished, String>),
    /// The assistant opened or imported a song through the control socket.
    Remote { peaks: Option<(PathBuf, PeakMap)> },
    /// The album's tones, captures and IRs, read on a worker.
    ToneLibrary(starfire_engine::tone::Library),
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
    Bounced(Result<starfire_engine::bounce::Report, String>),
}

use starfire_project::tone3000 as t3k3;

/// Mix mode's Bounce card: the album's settings, and the bounce running now or last done.
#[derive(Default)]
struct Bouncing {
    /// Loaded from the album's bounce.json the first time the card is drawn.
    opts: Option<starfire_engine::bounce::Options>,
    progress: Arc<std::sync::atomic::AtomicU32>,
    running: bool,
    choosing: bool,
    last: Option<Result<starfire_engine::bounce::Report, String>>,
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

/// This program's own path (the assistant's CLI starts `starfire mcp` from it), even after a
/// rebuild replaced the file.
fn self_exe() -> PathBuf {
    let p = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("starfire"));
    let s = p.display().to_string();
    s.strip_suffix(" (deleted)").map(PathBuf::from).unwrap_or(p)
}

pub struct App {
    engine: Arc<Mutex<Engine>>,
    transport: Arc<Transport>,
    _profile: starfire_audio::ProfileGuard,
    audio: starfire_audio::Audio,
    snap: Snapshot,
    peaks: HashMap<u32, Arc<Vec<f32>>>,
    peaks_for: Option<PathBuf>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    busy: Option<String>,
    mode: Mode,
    ai: starfire_ai::Settings,
    /// The open song's conversation with the assistant, and the song it belongs to.
    chat: chat::Chat,
    chat_for: Option<PathBuf>,
    chat_input: String,
    /// Set while the assistant works; storing true stops it.
    chat_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// The control socket the assistant's tools reach the engine through.
    control: Option<starfire_control::Server>,
    /// What the control socket knows about the app (refreshed before each request).
    extra: Arc<Mutex<starfire_control::Extra>>,
    /// The selected clip or range in the lanes.
    selection: Option<lanes::Selection>,
    /// Range edits apply to every track.
    range_all_tracks: bool,
    error: Option<(String, Instant)>,
    choice: Choice,
    theme: Theme,
    theme_stamp: Option<SystemTime>,
    theme_checked: Instant,
    zips: Vec<Vec<StemZip>>,
    album_songs: Vec<PathBuf>,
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
    meters: Arc<starfire_devices::Meters>,
    tone_ui: tone::State,
    library: Option<starfire_engine::tone::Library>,
    scanning: bool,
    t3k: T3k,
    bouncing: Bouncing,
    /// The track picked in the lane headers (its card leads the inspector).
    selected_track: Option<u32>,
    track_ui: track::State,
    /// The group picked in the lanes' group strip (its card leads the inspector).
    selected_group: Option<u32>,
    group_ui: track::GroupState,
    /// Starred captures and IRs (album-relative), saved in the album's `starred.json`.
    starred: std::collections::BTreeSet<String>,
    /// Guitar in/out peaks in dBFS with a short decay, and the input's slow peak.
    tone_in_db: f32,
    tone_out_db: f32,
    tone_hold_db: f32,
    /// The compressor's gain reduction, falling back slowly like a VU needle.
    tone_squash_db: f32,
    /// Waveforms of recorded takes by (track id, take id), and the song they belong to.
    take_peaks: HashMap<(u32, u32), Arc<Vec<f32>>>,
    take_peaks_for: Option<PathBuf>,
    /// The take being written (its number) and where it began (song seconds).
    live_from: Option<(u32, f64)>,
    add_track: Option<AddTrackForm>,
    /// Recording time left on the song's disk (hours), checked every few seconds.
    disk: Option<(Instant, Option<f64>)>,
    /// A short confirmation for the status bar ("take 2 recorded").
    info: Option<(String, Instant)>,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> App {
        fonts::install(&cc.egui_ctx);
        let saved = Saved::load();
        let scale = saved.scale.unwrap_or(1.5).clamp(1.0, 2.0);
        cc.egui_ctx.set_zoom_factor(scale);
        let choice = match saved.theme.as_deref() {
            None | Some("System") => Choice::System,
            Some(n) => Choice::Named(n.to_string()),
        };
        let theme = choice.resolve();
        let album = project::default_album_dir();
        let _ = std::fs::create_dir_all(&album);
        let mut engine = Engine::new(album.clone());
        let transport = engine.transport();
        let render = engine.render_state();
        transport.set_volume_db(saved.volume_db.unwrap_or(0.0));
        // Pro Audio first, then the client (the Pro Audio ports only exist after the switch).
        let profile = starfire_audio::ProfileGuard::engage(starfire_audio::SCARLETT_CARD);
        let frames = saved
            .buffer
            .filter(|b| BUFFER_CHOICES.contains(b))
            .unwrap_or(DEFAULT_FRAMES);
        let meters = engine.tone.meters();
        let guitar = engine.tone.take_processor().map(|tone| {
            let (recorder, capture) = starfire_engine::record::Recorder::new();
            engine.attach_recorder(recorder);
            starfire_audio::Guitar { tone, port: engine.tone.rig.input.clone(), capture: Some(capture) }
        });
        let audio = starfire_audio::Audio::start(render, transport.clone(), frames, guitar);
        let (tx, rx) = channel();
        let mut app = App {
            engine: Arc::new(Mutex::new(engine)),
            transport,
            _profile: profile,
            audio,
            snap: Snapshot::default(),
            peaks: HashMap::new(),
            peaks_for: None,
            tx,
            rx,
            busy: None,
            mode: Mode::Arrange,
            ai: starfire_ai::Settings::default(),
            chat: chat::Chat::default(),
            chat_for: None,
            chat_input: String::new(),
            chat_cancel: None,
            control: None,
            extra: Arc::new(Mutex::new(starfire_control::Extra::default())),
            selection: None,
            range_all_tracks: false,
            error: None,
            theme_stamp: theme::omarchy_stamp(),
            choice,
            theme,
            theme_checked: Instant::now(),
            zips: project::find_stem_zips(&project::default_stems_dir()),
            album_songs: project::album_songs(&album),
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
            track_ui: track::State::default(),
            selected_group: None,
            group_ui: track::GroupState::default(),
            starred: project::stars::load(&album),
            tone_in_db: -120.0,
            tone_out_db: -120.0,
            tone_hold_db: -120.0,
            tone_squash_db: 0.0,
            take_peaks: HashMap::new(),
            take_peaks_for: None,
            live_from: None,
            add_track: None,
            disk: None,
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
        app.start_control();
        let last = app
            .resume
            .as_ref()
            .and_then(|r| r.song.clone())
            .or_else(|| app.saved.last_song.clone())
            .filter(|p| p.join(starfire_model::SONG_FILE).is_file())
            .or_else(|| app.album_songs.first().cloned());
        if let Some(p) = last {
            app.run(
                vec![(Command::OpenSong { path: p }, Who::You)],
                "Opening the song…",
            );
        }
        app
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
            let lib = starfire_engine::tone::scan_library(&album);
            let _ = tx.send(Done::ToneLibrary(lib));
            if let Some(c) = repaint.lock().ok().and_then(|g| g.clone()) {
                c.request_repaint();
            }
        });
    }

    /// The Tone workbench in the song area.
    fn tone_workbench(&mut self, ui: &mut egui::Ui, rect: Rect) {
        if self.library.is_none() && !self.scanning {
            self.scan_tone_library();
        }
        let t = self.theme;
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
            starred: &self.starred,
        };
        let acts = tone::workbench(ui, rect, &mut self.tone_ui, &v);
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

    fn bounce_opts(&mut self) -> starfire_engine::bounce::Options {
        if self.bouncing.opts.is_none() {
            self.bouncing.opts = Some(starfire_engine::bounce::Options::load(&self.album_dir()));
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
                self.spawn_done(move || Done::Bounced(starfire_engine::bounce::run(&job, &o, &p)));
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
                self.spawn_done(move || Done::Bounced(starfire_engine::bounce::run(&job, &o, &p)));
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
            let extra = extra.lock().map(|x| x.clone()).unwrap_or_default();
            let mut e = engine.lock().unwrap_or_else(|p| p.into_inner());
            let before = e.song_dir().map(|p| p.to_path_buf());
            let r = starfire_control::call(&mut e, tool, args, &extra);
            let loads = args.get("commands").and_then(|c| c.as_array()).is_some_and(|cs| {
                cs.iter().any(|c| matches!(c.get("cmd").and_then(|v| v.as_str()), Some("import_zip" | "open_song" | "merge_tracks")))
            });
            let peaks = if loads || e.song_dir() != before.as_deref() { song_peaks(&e) } else { None };
            drop(e);
            if peaks.is_some() {
                let _ = tx.send(Done::Remote { peaks });
            }
            if let Some(c) = repaint.lock().ok().and_then(|g| g.clone()) {
                c.request_repaint();
            }
            r
        };
        let path = starfire_control::default_socket();
        match starfire_control::serve(&path, Arc::new(handler)) {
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
                    format!("{track}, a range from bar {} to bar {}", starfire_engine::fmt_bar((s.s_to_bar(sel.a_s) * 100.0).round() / 100.0), starfire_engine::fmt_bar((s.s_to_bar(sel.b_s) * 100.0).round() / 100.0))
                } else {
                    format!("{track}, the clip at bar {}", starfire_engine::fmt_bar((s.s_to_bar(sel.a_s) * 100.0).round() / 100.0))
                })
            }
            _ => None,
        };
        let picked = self.selected_track.and_then(|id| self.snap.song.as_deref().and_then(|s| s.track(id))).map(|t| format!("the track {} (its card is open)", t.name));
        let picked = picked.or_else(|| self.selected_group.and_then(|id| self.snap.song.as_deref().and_then(|s| s.group(id))).map(|g| format!("the group {} (its card is open)", g.name)));
        let sel = match (sel, picked) {
            (Some(a), Some(b)) => Some(format!("{a}; also {b}")),
            (a, b) => a.or(b),
        };
        let x = starfire_control::Extra {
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

    fn ask(&mut self, request: String) {
        let request = request.trim().to_string();
        if request.is_empty() || self.chat_busy() {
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
        if settings.backend == starfire_ai::Backend::Codex {
            // Codex: the one-shot path (commands in the reply, run afterwards).
            let x = self.extra.lock().map(|x| x.clone()).unwrap_or_default();
            let ctx = starfire_ai::Context { summary: self.engine.try_lock().ok().and_then(|e| e.summary()), zips: x.zips, album_songs: x.album_songs, mode: x.mode };
            std::thread::spawn(move || {
                let r = starfire_ai::ask(&settings, &request, &ctx).map_err(|e| e.to_string());
                let _ = tx.send(Done::Ai(r));
                wake();
            });
            return;
        }
        let Some(sock) = self.control.as_ref().map(|c| c.path().display().to_string()) else {
            if let Some(t) = self.chat.running() {
                t.state = chat::State::Failed("the control socket isn't running, so the assistant can't reach the song (see starfire.log)".into());
            }
            self.chat_cancel = None;
            return;
        };
        let mcp = starfire_ai::chat::McpServer { command: self_exe(), args: vec!["mcp".into(), "--socket".into(), sock] };
        let session = match &self.chat.session {
            Some(id) => starfire_ai::chat::Session { id: id.clone(), resume: true },
            None => starfire_ai::chat::Session::new(),
        };
        // Long tool calls (an import) can be quiet for a while.
        let settings = starfire_ai::Settings { timeout: settings.timeout.max(Duration::from_secs(240)), ..settings };
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let w2 = wake.clone();
            let r = starfire_ai::chat::turn(&settings, &session, &request, &mcp, &cancel, move |ev| {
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
        let song = self.snap.song.as_ref().map(|s| s.name.clone());
        if let Some(t) = self.chat.running() {
            t.state = state;
            t.elapsed_s = elapsed;
            let text = t.text();
            log_exchange(&text, song.as_deref());
        }
        self.chat.save(self.chat_for.as_deref());
    }

    fn apply_peaks(&mut self, peaks: Option<(PathBuf, PeakMap)>) {
        if let Some((dir, p)) = peaks {
            self.peaks = p;
            self.peaks_for = Some(dir.clone());
            self.saved.last_song = Some(dir);
            self.saved.store();
            self.album_songs = project::album_songs(&project::default_album_dir());
            self.show_import = false;
        }
    }

    fn poll_jobs(&mut self) {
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
                Done::Remote { peaks } => self.apply_peaks(peaks),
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
                    use starfire_ai::chat::Event;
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

    fn refresh_snapshot(&mut self) {
        if let Ok(mut e) = self.engine.try_lock() {
            e.set_practicing(self.mode == Mode::Practice);
            e.set_record_mode(self.mode == Mode::Record);
            for m in e.poll() {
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
                self.take_peaks_for = dir;
            }
            if let Some(song) = e.song() {
                for tr in &song.tracks {
                    for k in &tr.takes {
                        if !self.take_peaks.contains_key(&(tr.id, k.id))
                            && let Some(a) = e.take_audio(tr.id, k.id)
                        {
                            self.take_peaks.insert((tr.id, k.id), Arc::new(lanes::peaks(a)));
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
                    let rt = starfire_audio::Latency::for_buffer(st.buffer).round_trip_frames as f64 / sr;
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
                armed: e.armed(),
                recording: e.recording(),
                live_take: live,
                auditioning: e.auditioning(),
            };
        }
    }

    fn follow_system_theme(&mut self, ctx: &egui::Context) {
        if self.theme_checked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.theme_checked = Instant::now();
        if self.choice == Choice::System {
            let stamp = theme::omarchy_stamp();
            if stamp != self.theme_stamp {
                self.theme_stamp = stamp;
                self.theme = self.choice.resolve();
                apply_visuals(ctx, &self.theme);
            }
        }
    }

    fn set_theme(&mut self, ctx: &egui::Context, choice: Choice) {
        self.saved.theme = Some(match &choice {
            Choice::System => "System".into(),
            Choice::Named(n) => n.clone(),
        });
        self.saved.store();
        self.choice = choice;
        self.theme = self.choice.resolve();
        apply_visuals(ctx, &self.theme);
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
        if let Some((a, b)) = r.loop_bars {
            let _ = e.execute(Command::SetLoop { start_bar: a, end_bar: b }, Who::You);
        }
        if let Some(sr) = e.song().map(|s| s.sample_rate) {
            self.transport.locate((r.play_s.max(0.0) * sr as f64) as u64);
        }
    }

    /// Restarts into a new release build when one has landed and nothing is going on.
    fn maybe_update(&mut self, ctx: &egui::Context) {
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
                loop_bars: e.loop_bars(),
                mode: MODES.iter().position(|m| m.1 == self.mode).unwrap_or(0),
                chat_input: self.chat_input.clone(),
                history: e.export_history(),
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
        starts.dedup_by(|a, b| starfire_model::same_line(*a, *b));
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

    fn hotkeys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        // "/" or Ctrl+K: talk to the assistant.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Slash) || i.consume_key(egui::Modifiers::COMMAND, Key::K)) {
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
                self.tone_ui.sel = tone::BLOCKS[n];
            }
            let (b, m) = ctx.input(|i| (i.modifiers.is_none() && i.key_pressed(Key::B), i.modifiers.is_none() && i.key_pressed(Key::M)));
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
                && let Some(tr) = self.snap.armed.and_then(|id| self.snap.song.as_ref().and_then(|s| s.track(id)).cloned())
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
            if self.selection.is_some() {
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
            starfire_model::clip_edit::at(tr.clips(), sel.a_s, 0.0).map(|i| tr.clips()[i].clone());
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
        self.quick(if self.transport.playing() {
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
        ui.painter().line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1.0, t.line),
        );
        // Keeps the glitch count current while nothing else repaints.
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        // Every item sits in one 48 px row centred in the bar, so nothing can drift up or down:
        // the tallest item (the mode switch, 40 + 2×4 px) fills the row exactly.
        let row =
            Rect::from_center_size(rect.center(), Vec2::new(rect.width() - 48.0, HEADER_ROW_H));
        ui.scope_builder(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            ui.label(RichText::new("STAR/FIRE").font(fonts::heading(18.0)).color(t.bright).extra_letter_spacing(5.8));
            let sel = MODES.iter().position(|(_, m)| *m == self.mode).unwrap_or(0);
            if let Some(i) = widgets::segmented(ui, &t, &MODES.map(|m| m.0), sel, 40.0, false) {
                self.mode = MODES[i].1;
            }
            // Transport (an M1 addition to the title bar, see BASELINE.md).
            ui.spacing_mut().item_spacing.x = 8.0;
            let playing = self.transport.playing();
            if widgets::icon_button(ui, &t, Vec2::splat(40.0), t.raised, t.text, widgets::Glyph::ToStart, "To the beginning (Home)").clicked() {
                self.quick(Command::Locate { bar: 0.0.into() });
            }
            if widgets::icon_button(ui, &t, Vec2::splat(40.0), t.raised, t.text, widgets::Glyph::Back, "Previous section (←)\nThe start of this section, or the one before if you're already there").clicked() {
                self.jump_section(false);
            }
            let (fill, fg, g, tip) = if playing { (t.accent, t.bg, widgets::Glyph::Stop, "Stop (Space)") } else { (t.accent, t.bg, widgets::Glyph::Play, "Play (Space)") };
            if widgets::icon_button(ui, &t, Vec2::new(56.0, 40.0), fill, fg, g, tip).clicked() {
                self.toggle_play();
            }
            let recording = self.snap.recording.is_some();
            // Recording: solid, pulsing once a second; armed: a red dot; otherwise dim.
            let (fill, fg) = if recording {
                let now = ui.input(|i| i.time);
                let on = (now * 2.0).floor() as i64 % 2 == 0;
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                (if on { t.rec } else { theme::mix(t.rec, t.bg, 0.35) }, t.bg)
            } else if self.snap.armed.is_some() {
                (t.raised, t.rec)
            } else {
                (t.raised, t.dim)
            };
            let tip = if recording { "Stop recording (R in Record mode)" } else if self.snap.armed.is_some() { "Record onto the armed track (R in Record mode)" } else { "Record: arm a track first (R on its header, or + Track in Record mode)" };
            if widgets::icon_button(ui, &t, Vec2::new(56.0, 40.0), fill, fg, widgets::Glyph::Record, tip).clicked() {
                self.record();
            }
            if widgets::icon_button(ui, &t, Vec2::splat(40.0), t.raised, t.text, widgets::Glyph::Forward, "Next section (→)").clicked() {
                self.jump_section(true);
            }
            if let Some(s) = &self.snap.song {
                let p = self.play_s();
                let (bar, beat) = s.bar_beat(p);
                ui.add_space(6.0);
                widgets::centered_text(ui, &format!("{}.{}", bar.max(0), beat), fonts::mono(24.0), t.bright, 64.0);
                widgets::centered_text(ui, &format!("{}:{:04.1}", (p / 60.0) as u32, p % 60.0), fonts::mono_medium(14.0), t.dim, 60.0);
                let on = s.click.enabled;
                ui.add_space(6.0);
                let b = if on { widgets::pill_accent(ui, &t, "Click on") } else { widgets::pill(ui, &t, "Click off") };
                if b.on_hover_text("Metronome on/off (C)").clicked() {
                    self.quick(Command::SetClick { on: !on });
                }
            }
            // Latency and glitch readouts.
            ui.add_space(14.0);
            let st = self.audio.status();
            if st.running {
                use starfire_audio::Latency;
                let l = Latency::for_buffer(st.buffer);
                let rt = Latency::ms(l.round_trip_frames, st.sample_rate);
                let tip = format!(
                    "Round trip, output jack to input jack: {rt:.1} ms ({} frames), {}.\nThis is what you feel when playing through STAR/FIRE, and what recordings are shifted back by.\nBuffer: {} frames ({:.2} ms). Change it in the Theme menu.",
                    l.round_trip_frames,
                    if l.measured { "measured with a loopback cable" } else { "estimated (measured only at 64 and 128 frames)" },
                    st.buffer,
                    Latency::ms(st.buffer, st.sample_rate),
                );
                let value = format!("{}{rt:.1} ms", if l.measured { "" } else { "≈" });
                widgets::readout(ui, &t, "LATENCY", &value, t.bright, &tip);
                let g = st.xruns;
                let gcol = if g == 0 { t.ok } else { t.rec };
                let tip = format!(
                    "Audio cycles that missed their deadline (xruns) since STAR/FIRE started or this was last reset. Each one is a click or a short gap.\n{} cycles at {} frames · slowest {} µs\nClick to reset.",
                    st.callbacks, st.buffer, st.max_callback_us
                );
                if widgets::readout(ui, &t, "GLITCHES", &g.to_string(), gcol, &tip).clicked() {
                    self.audio.reset_counters();
                }
            } else {
                widgets::readout(ui, &t, "AUDIO", "off", t.rec, &st.error.unwrap_or_else(|| "Audio did not start".into()));
            }
            // App volume: what you hear only, never the mix or a bounce.
            let off = starfire_engine::render::VOLUME_OFF_DB;
            let db = self.transport.volume_db();
            let tip = "STAR/FIRE's output volume. It sets what you hear and nothing else: the song's mix, \
                       its meter and bounces are not affected.\nDrag or click to set · scroll for 1 dB steps · \
                       double-click for 0 dB.\nThe thin line under it is the level you are hearing.";
            let (_, edit) = widgets::volume_fader(ui, &t, "VOLUME", db, off, self.meter_peak * self.transport.volume_gain(), tip);
            if let Some(e) = edit {
                self.transport.set_volume_db(e.db);
                if e.done {
                    self.saved.volume_db = Some(self.transport.volume_db());
                    self.saved.store();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let label = format!("Theme · {}", self.choice.label());
                let resp = widgets::pill(ui, &t, &label);
                let mut pick: Option<Choice> = None;
                egui::Popup::from_toggle_button_response(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(240.0).show(|ui| {
                    if ui.selectable_label(self.choice == Choice::System, format!("System ({})", theme::omarchy_name().unwrap_or_else(|| "none".into()))).clicked() {
                        pick = Some(Choice::System);
                    }
                    for n in theme::NAMES {
                        if ui.selectable_label(self.choice == Choice::Named(n.into()), n).clicked() {
                            pick = Some(Choice::Named(n.into()));
                        }
                    }
                    ui.separator();
                    let cur = self.audio.status().buffer;
                    ui.label(RichText::new(format!("Audio buffer · {cur} frames ({:.1} ms)", cur as f64 / 48.0)).color(t.dim));
                    ui.horizontal_wrapped(|ui| {
                        for b in BUFFER_CHOICES {
                            if ui.selectable_label(cur == b, b.to_string()).clicked() {
                                self.audio.set_buffer(b);
                                self.audio.reset_counters();
                                self.saved.buffer = Some(b);
                                self.saved.store();
                            }
                        }
                    });
                    ui.separator();
                    ui.label(RichText::new(format!("UI scale {:.0}%", self.scale * 100.0)).color(t.dim));
                    ui.horizontal(|ui| {
                        for s in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
                            if ui.selectable_label((self.scale - s).abs() < 0.01, format!("{:.0}%", s * 100.0)).clicked() {
                                self.scale = s;
                                self.saved.scale = Some(s);
                                self.saved.store();
                                ui.ctx().set_zoom_factor(s);
                            }
                        }
                    });
                });
                if let Some(c) = pick {
                    self.set_theme(ui.ctx(), c);
                }
                // Drop the less important labels first when the window is narrow.
                if let Some(s) = &self.snap.song {
                    let room = ui.available_width();
                    if room > 330.0 {
                        widgets::centered_text(ui, &format!("{:.2} BPM · {}/4", s.bpm, s.beats_per_bar), fonts::mono_medium(14.0), t.dim, 0.0);
                    }
                    if room > 150.0 {
                        widgets::centered_text(ui, &s.name, fonts::heading_medium(16.0), t.bright, 0.0);
                    }
                    if room > 470.0 {
                        widgets::centered_text(ui, &format!("{} ›", s.album), fonts::ui(14.0), t.dim, 0.0);
                    }
                }
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let t = self.theme;
        ui.painter().rect_filled(rect, CornerRadius::ZERO, t.panel);
        ui.painter().line_segment(
            [rect.left_top(), rect.right_top()],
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
                self.disk = Some((Instant::now(), starfire_engine::record::minutes_left(dir, sr).map(|m| m / 60.0)));
            }
            if let Some((_, Some(h))) = self.disk {
                rec.push_str(&format!("Disk: {} of recording left   ·   ", if h >= 10.0 { format!("{h:.0} h") } else if h >= 1.0 { format!("{h:.1} h") } else { format!("{:.0} min", h * 60.0) }));
            }
        }
        let left = format!("{rec}{audio}   ·   {master}   ·   Snap: {}   ·   {click} {rate_warn}{update}", self.saved.snap.label());
        let p = ui.painter();
        let g = p.layout_no_wrap(
            left,
            fonts::ui(12.0),
            if st.running { t.dim } else { t.rec },
        );
        let w = g.size().x;
        p.galley(
            Pos2::new(rect.left() + 24.0, rect.center().y - g.size().y / 2.0),
            g,
            t.dim,
        );
        // Output peak meter and the safety limiter's count.
        let mx = rect.left() + 24.0 + w + 18.0;
        let meter =
            Rect::from_min_size(Pos2::new(mx, rect.center().y - 4.0), Vec2::new(120.0, 8.0));
        p.rect_filled(meter, CornerRadius::same(4), t.raised);
        let pk = self.meter_peak.clamp(0.0, 1.0);
        let db = if pk > 0.0 { 20.0 * pk.log10() } else { -60.0 };
        let fill_w = ((db + 60.0) / 60.0).clamp(0.0, 1.0) * meter.width();
        p.rect_filled(
            Rect::from_min_size(meter.min, Vec2::new(fill_w, meter.height())),
            CornerRadius::same(4),
            if db > -1.0 {
                t.rec
            } else if db > -6.0 {
                t.accent
            } else {
                t.ok
            },
        );
        let overs = self.transport.overs();
        if overs > 0 {
            p.text(
                Pos2::new(meter.right() + 12.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                format!("limiter caught {overs} frames"),
                fonts::semi(12.0),
                t.rec,
            );
        }
        let right = match (&self.error, &self.info) {
            (Some((e, at)), _) if at.elapsed() < Duration::from_secs(12) => (e.clone(), t.rec),
            (_, Some((m, at))) if at.elapsed() < Duration::from_secs(8) => (m.clone(), t.ok),
            _ => (
                format!(
                    "Assistant: {}",
                    match self.ai.backend {
                        starfire_ai::Backend::Claude => "Claude",
                        starfire_ai::Backend::Codex => "Codex",
                    }
                ),
                t.dim,
            ),
        };
        p.text(
            Pos2::new(rect.right() - 24.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            right.0,
            fonts::ui(12.0),
            right.1,
        );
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
            egui::Frame::new().fill(t.panel).stroke(Stroke::new(1.5, t.accent)).corner_radius(CornerRadius::same(14)).inner_margin(egui::Margin::same(18)).show(ui, |ui| {
                ui.set_width(w - 36.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                widgets::card_title(ui, &t, "New track");
                if let Some(k) = widgets::segmented(ui, &t, &TRACK_KINDS.map(|k| k.0), form.kind, 34.0, true)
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
                row(ui, "Input", &port);
                row(ui, "Tone", &what);
                row(ui, "Saves", "your tone + the clean DI");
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
        let mut actions = Vec::new();
        let mut clip_actions = Vec::new();
        let mut section_cmds = Vec::new();
        let mut tone_cmds = Vec::new();
        let mut rec_acts = Vec::new();
        let mut bounce_acts = Vec::new();
        let mut track_acts = Vec::new();
        // Cards on top, the assistant below. The border drags freely (double-click resets); near a
        // card's bottom edge it clicks onto it, so a card isn't cut by a few pixels.
        let area = rect.shrink(INSPECTOR_PAD);
        let layout_id = ui.make_persistent_id("cards_layout");
        // Last frame's cards: content height and each card's bottom, from the content's top.
        let (content_h, bottoms): (f32, Vec<f32>) = ui.data(|d| d.get_temp(layout_id)).unwrap_or((f32::INFINITY, Vec::new()));
        let max_cards = (area.height() - CHAT_H_MIN - CHAT_GAP).max(CARDS_H_MIN);
        // By default the cards take up to 45%, less when they fit in less; a height the musician
        // dragged to is kept even when the cards are shorter (the assistant stays that size).
        let want = match self.saved.cards_h {
            Some(h) => h,
            None => (area.height() * 0.45).min(content_h),
        };
        let mut cards_h = want.min(max_cards).max(CARDS_H_MIN.min(max_cards));
        if cards_h < content_h - 0.5
            && let Some(b) = bottoms.iter().copied().filter(|b| (*b - cards_h).abs() <= SNAP_PX && *b >= CARDS_H_MIN * 0.5 && *b <= max_cards).min_by(|a, b| (a - cards_h).abs().total_cmp(&(b - cards_h).abs()))
        {
            cards_h = b;
        }
        let cards_rect = Rect::from_min_size(area.min, Vec2::new(area.width(), cards_h));
        let chat_rect = Rect::from_min_max(Pos2::new(area.left(), cards_rect.bottom() + CHAT_GAP), area.max);
        let handle = Rect::from_min_max(Pos2::new(area.left(), cards_rect.bottom()), Pos2::new(area.right(), chat_rect.top()));
        let r = ui.interact(handle, ui.make_persistent_id("chat_divider"), egui::Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::ResizeVertical);
        let raw_id = ui.make_persistent_id("cards_h_raw");
        if r.drag_started() {
            ui.data_mut(|d| d.insert_temp(raw_id, cards_h));
        }
        if r.dragged() {
            // Follow the hand.
            let raw: f32 = ui.data(|d| d.get_temp(raw_id)).unwrap_or(cards_h) + r.drag_delta().y;
            ui.data_mut(|d| d.insert_temp(raw_id, raw));
            self.saved.cards_h = Some(raw.clamp(CARDS_H_MIN, max_cards));
            ui.ctx().request_repaint();
        }
        if r.drag_stopped() {
            self.saved.cards_h = Some(cards_h);
            self.saved.store();
        }
        if r.double_clicked() {
            self.saved.cards_h = None;
            self.saved.store();
        }
        if r.hovered() || r.dragged() {
            let y = handle.center().y;
            ui.painter().line_segment([Pos2::new(area.left() + 40.0, y), Pos2::new(area.right() - 40.0, y)], Stroke::new(2.0, t.accent));
        }
        let suggestions: &[&str] = if self.snap.song.is_none() { &["Import The Fellowship", "What can you do?"] } else { &["Name the sections", "What's in the chorus?", "Loop the solo"] };
        let backend = match self.ai.backend {
            starfire_ai::Backend::Claude => format!("Claude · {}", self.ai.model.as_deref().unwrap_or("default")),
            starfire_ai::Backend::Codex => "Codex (one-shot)".to_string(),
        };
        let view = chat::View { t: &t, chat: &self.chat, busy: self.chat_busy(), can_undo_last: self.can_undo_last_turn(), suggestions, backend: &backend };
        let chat_acts = chat::panel(ui, chat_rect, &view, &mut self.chat_input);
        for a in chat_acts {
            match a {
                chat::Action::Send(q) => self.ask(q),
                chat::Action::Stop => self.stop_chat(),
                chat::Action::NewChat => {
                    if !self.chat_busy() {
                        self.chat.archive(self.chat_for.as_deref());
                    }
                }
                chat::Action::UndoLast => self.undo_last_turn(),
                chat::Action::Copy(text) => copy_to_clipboard(ui.ctx(), text),
            }
        }
        ui.ctx().data_mut(|d| d.remove::<Vec<Rect>>(widgets::card_rects_id()));
        let mut content_top = cards_rect.top();
        let viewport = ui.scope_builder(egui::UiBuilder::new().max_rect(cards_rect), |ui| {
            egui::ScrollArea::vertical().id_salt("inspector_cards").auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible).show(ui, |ui| {
                content_top = ui.min_rect().top();
                let o = self.bounce_opts();
                if let Some(song) = self.snap.song.as_deref()
                    && let Some(tr) = self.selected_track.and_then(|id| song.track(id))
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
                    };
                    track_acts = track::card_ui(ui, &tv, &mut self.track_ui);
                    ui.add_space(14.0);
                } else if let Some(song) = self.snap.song.as_deref()
                    && let Some(g) = self.selected_group.and_then(|id| song.group(id))
                {
                    let color = song.members(g.id).next().map(|tr| lanes::track_color(&t, tr)).unwrap_or(t.accent);
                    track_acts = track::group_card_ui(ui, &track::GroupView { t: &t, song, group: g, color }, &mut self.group_ui);
                    ui.add_space(14.0);
                }
                if let (Some(sel), Some(song)) = (self.selection, self.snap.song.as_deref()) {
                    clip_actions = inspector::clip_card(ui, &t, song, sel, self.range_all_tracks);
                    ui.add_space(14.0);
                }
                if self.mode == Mode::Arrange
                    && let Some(song) = self.snap.song.as_deref()
                {
                    section_cmds = inspector::section_card(ui, &t, song, self.play_s(), self.saved.snap);
                    if !section_cmds.is_empty() || song.section_at_bar(song.s_to_bar(self.play_s())).is_some() {
                        ui.add_space(14.0);
                    }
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
                            let counting = self.transport.counting_in().map(|f| (f / (song.beat_s() * song.sample_rate as f64)).ceil() as u32);
                            let pv = inspector::PracticeView { song, play_s: self.play_s(), loop_bars: self.snap.loop_bars, comparing: self.snap.comparing, counting_in: counting };
                            section_cmds = inspector::practice_card(ui, &t, &pv);
                            if counting.is_some() {
                                ui.ctx().request_repaint();
                            }
                        } else {
                            inspector::later(ui, &t, "Practice", "M2", "Import or open a song first.");
                        }
                    }
                    Mode::Tone => {
                        let iv = tone::InputView {
                            t: &t,
                            rig: &self.snap.tone.rig,
                            port: self.audio.guitar_port(),
                            running: self.meters.running(),
                            in_db: self.tone_in_db,
                            out_db: self.tone_out_db,
                            in_hold_db: self.tone_hold_db,
                            gate_open: self.meters.gate_open(),
                        };
                        tone_cmds = tone::input_card(ui, &iv);
                    }
                    Mode::Record => {
                        if let Some(song) = self.snap.song.as_deref() {
                            let st = self.audio.status();
                            let l = starfire_audio::Latency::for_buffer(st.buffer);
                            let counting = self.transport.counting_in().map(|f| (f / (song.beat_s() * song.sample_rate as f64)).ceil() as u32);
                            let rv = record::View {
                                t: &t,
                                song,
                                armed: self.snap.armed,
                                recording: self.snap.recording,
                                live_take: self.snap.live_take,
                                play_s: self.play_s(),
                                loop_bars: self.snap.loop_bars,
                                counting_in: counting,
                                in_db: self.tone_in_db,
                                round_trip_ms: starfire_audio::Latency::ms(l.round_trip_frames, st.sample_rate.max(1)),
                                tone: &self.snap.tone.tone,
                                rig: &self.snap.tone.rig,
                                auditioning: self.snap.auditioning,
                            };
                            rec_acts = record::cards(ui, &rv);
                        } else {
                            inspector::later(ui, &t, "Record", "M3", "Import or open a song first.");
                        }
                    }
                    Mode::Mix => {
                        let opts = self.bounce_opts();
                        if let Some(song) = self.snap.song.as_deref() {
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
                            ui.add_space(14.0);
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
            widgets::round_off(ui.painter(), edge, 14.0, top, t.bg, t.line);
        }
        for cmd in section_cmds {
            self.quick(cmd);
        }
        for a in bounce_acts {
            self.bounce_action(a);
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
                track::Action::Open(dir) => self.bounce_action(bounce::Action::Open(dir)),
            }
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
        app.refresh_snapshot();
        app.follow_song_chat();
        app.meter_peak = (app.meter_peak * 0.85).max(app.transport.take_peak());
        if matches!(app.mode, Mode::Tone | Mode::Record) {
            let to_db = |x: f32| if x > 1e-6 { 20.0 * x.log10() } else { -120.0 };
            let (i, o) = (to_db(app.meters.take_input()), to_db(app.meters.take_output()));
            app.tone_in_db = (app.tone_in_db - 1.5).max(i);
            app.tone_out_db = (app.tone_out_db - 1.5).max(o);
            app.tone_hold_db = (app.tone_hold_db - 0.15).max(i);
            app.tone_squash_db = (app.tone_squash_db - 0.5).max(app.meters.take_compression()).max(0.0);
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        app.follow_system_theme(&ctx);
        app.hotkeys(&ctx);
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
        let song_rect = Rect::from_min_size(
            main.min + Vec2::new(0.0, INSPECTOR_PAD),
            // Flush with the status bar at the bottom.
            Vec2::new(song_w, (main.height() - INSPECTOR_PAD).max(0.0)),
        );
        let insp_rect = Rect::from_min_max(Pos2::new(song_rect.right(), main.top()), main.max);

        // The divider between the song area and the inspector. It's laid out after both sides
        // (below), so it wins the pointer where it overlaps the lanes.
        let divider = Rect::from_center_size(
            Pos2::new(song_rect.right(), main.center().y),
            Vec2::new(DIVIDER_HIT_W, main.height()),
        );

        app.title_bar(ui, title);
        if app.mode == Mode::Tone {
            app.tone_workbench(ui, song_rect);
        } else if let Some(song) = app.snap.song.clone() {
            let v = lanes::View {
                t: &t,
                song: &song,
                peaks: &app.peaks,
                play_s: app.play_s(),
                loop_bars: app.snap.loop_bars,
                snap: app.saved.snap,
                analysed: song
                    .sync
                    .as_ref()
                    .map(|r| r.analysed_track)
                    .filter(|_| app.mode == Mode::Arrange),
                show_bar1: app.mode == Mode::Arrange,
                selection: app.selection,
                selected_track: app.selected_track,
                selected_group: app.selected_group,
                take_peaks: &app.take_peaks,
                rec: (app.mode == Mode::Record).then_some(lanes::RecView {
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
                    lanes::Action::LoopSection(name) => app.quick(Command::LoopSection { name }),
                    lanes::Action::SetSnap(sn) => {
                        app.saved.snap = sn;
                        app.saved.store();
                    }
                    lanes::Action::Run(cmd) => app.quick(cmd),
                    lanes::Action::Mute(track, on) => app.quick(Command::SetMute { track, on }),
                    lanes::Action::Gain(track, db) => app.quick(Command::SetGain { track, db }),
                    lanes::Action::Pan(track, pan) => app.quick(Command::SetPan { track, pan }),
                    lanes::Action::Solo(track, on) => app.quick(Command::SetSolo { track, on }),
                    lanes::Action::Select(sel) => app.selection = sel,
                    lanes::Action::SelectTrack(id) => {
                        app.selected_group = None;
                        app.selected_track = if app.selected_track == Some(id) { None } else { Some(id) };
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
                    "Choose a stem zip in the Import card, or ask STAR/FIRE.".into()
                }),
                fonts::ui(14.0),
                t.dim,
            );
        }
        if app.mode == Mode::Record {
            app.add_track_popover(ui.ctx(), song_rect);
        } else {
            app.add_track = None;
        }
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
        // No border: a faint grip, and an accent line only while you're on it.
        let x = song_rect.right();
        if r.hovered() || r.dragged() {
            ui.painter().line_segment(
                [
                    Pos2::new(x, main.top() + INSPECTOR_PAD),
                    Pos2::new(x, main.bottom() - INSPECTOR_PAD),
                ],
                Stroke::new(2.0, t.accent),
            );
        } else {
            for k in -1..=1 {
                ui.painter().circle_filled(
                    Pos2::new(x, main.center().y + k as f32 * 8.0),
                    1.6,
                    t.dim.gamma_multiply(0.6),
                );
            }
        }
        app.status_bar(ui, status);

        if app.snap.recording.is_some() {
            // The recording ends a moment after Stop; keep polling until its tail is in.
            ctx.request_repaint_after(Duration::from_millis(50));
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

fn apply_visuals(ctx: &egui::Context, t: &Theme) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = t.bg;
    v.window_fill = t.panel;
    v.window_stroke = Stroke::new(1.0, t.line);
    v.extreme_bg_color = t.bg;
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
        wv.corner_radius = CornerRadius::same(8);
    }
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    v.popup_shadow = egui::epaint::Shadow::NONE;
    v.window_shadow = egui::epaint::Shadow::NONE;
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.button_padding = Vec2::new(14.0, 6.0);
        // Scrollbars (inspector cards, chat): thicker, and kept clear of the content.
        s.spacing.scroll = egui::style::ScrollStyle {
            bar_width: 10.0,
            bar_inner_margin: 10.0,
            bar_outer_margin: 4.0,
            ..egui::style::ScrollStyle::solid()
        };
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.interaction.selectable_labels = false;
    });
}

/// Opens the STAR/FIRE window.
pub fn run() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("STAR/FIRE")
            .with_app_id("starfire")
            .with_inner_size([1707.0 * 1.5, 1920.0 * 1.5])
            .with_min_inner_size([900.0, 700.0]),
        ..Default::default()
    };
    eframe::run_native(
        "starfire",
        opts,
        Box::new(|cc| Ok(Box::new(Shell { app: App::new(cc) }))),
    )
}

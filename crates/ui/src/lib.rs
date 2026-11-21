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

mod chat;
mod fonts;
mod inspector;
mod lanes;
mod theme;
mod update;
mod widgets;

use eframe::egui::{self, CornerRadius, Key, Pos2, Rect, RichText, Stroke, Vec2};
use starfire_engine::{Command, Engine, Who, render::Transport};
use starfire_model::Song;
use starfire_project::{self as project, StemZip};
use std::collections::HashMap;
use std::path::PathBuf;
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
const CHAT_H_MIN: f32 = 240.0;
const CARDS_H_MIN: f32 = 160.0;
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
    Record,
    Mix,
}

const MODES: [(&str, Mode); 4] = [
    ("Arrange", Mode::Arrange),
    ("Practice", Mode::Practice),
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
        let engine = Engine::new(album.clone());
        let transport = engine.transport();
        let render = engine.render_state();
        transport.set_volume_db(saved.volume_db.unwrap_or(0.0));
        // Pro Audio first, then the client (the Pro Audio ports only exist after the switch).
        let profile = starfire_audio::ProfileGuard::engage(starfire_audio::SCARLETT_CARD);
        let frames = saved
            .buffer
            .filter(|b| BUFFER_CHOICES.contains(b))
            .unwrap_or(DEFAULT_FRAMES);
        let audio = starfire_audio::Audio::start(render, transport.clone(), frames);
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
                    .map(|s| s.starts_with("Imported") || s.starts_with("Opened"))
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
                cs.iter().any(|c| matches!(c.get("cmd").and_then(|v| v.as_str()), Some("import_zip" | "open_song")))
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
        let idle = !self.transport.playing() && self.busy.is_none() && !self.chat_busy() && self.resume.is_none() && self.last_input.elapsed() >= update::IDLE;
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
        // Editing, as in Logic: Ctrl+T split at the playhead, Delete/Backspace remove, M mute.
        let (split, delete, mute, esc) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(Key::T),
                i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace),
                !i.modifiers.command && i.key_pressed(Key::M),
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
            self.selection = None;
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
        let left = format!("{audio}   ·   {master}   ·   Snap: {}   ·   {click} {rate_warn}{update}", self.saved.snap.label());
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
        let right = match &self.error {
            Some((e, at)) if at.elapsed() < Duration::from_secs(12) => (e.clone(), t.rec),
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

    fn inspector(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let t = self.theme;
        let mut actions = Vec::new();
        let mut clip_actions = Vec::new();
        let mut section_cmds = Vec::new();
        // Cards on top, the assistant below. The border between them snaps to a card's bottom
        // edge, so the assistant never sits over half a card; it drags (double-click resets).
        let area = rect.shrink(INSPECTOR_PAD);
        let layout_id = ui.make_persistent_id("cards_layout");
        // Last frame's cards: content height and each card's bottom, from the content's top.
        let (content_h, bottoms): (f32, Vec<f32>) = ui.data(|d| d.get_temp(layout_id)).unwrap_or((f32::INFINITY, Vec::new()));
        let max_cards = (area.height() - CHAT_H_MIN - CHAT_GAP).max(CARDS_H_MIN);
        let want = self.saved.cards_h.unwrap_or(area.height() * 0.45);
        let mut cards_h = want.min(content_h).min(max_cards).max(CARDS_H_MIN.min(max_cards));
        if cards_h < content_h - 0.5
            && let Some(b) = bottoms.iter().copied().filter(|b| *b <= cards_h + 0.5 && *b >= CARDS_H_MIN * 0.5).reduce(f32::max)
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
            // Follow the hand; the drawn border jumps from card edge to card edge.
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
            egui::ScrollArea::vertical().id_salt("inspector_cards").auto_shrink([false, false]).show(ui, |ui| {
                content_top = ui.min_rect().top();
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
                    Mode::Record => inspector::later(ui, &t, "Record", "M3", "Guitar through the built-in NAM amp (Mark IIC+ Lead), loop takes and comping, recorded takes lined up using the measured 3.44 ms round trip."),
                    Mode::Mix => inspector::later(ui, &t, "Mix", "M4", "Plugin chains (CLAP, VST3, LV2) per track and the headphone mix."),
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
        if let Some(song) = app.snap.song.clone() {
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
                    lanes::Action::Solo(track, on) => app.quick(Command::SetSolo { track, on }),
                    lanes::Action::Select(sel) => app.selection = sel,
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

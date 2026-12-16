//! The app's own commands (`app_command`) and what it shows (`app_state`), run on the UI thread
//! through the same methods the buttons call. The table of commands, their help and the CLI
//! parsing live in [`aquafire_studio_control::ui`]; this is where each one is done.

use crate::{App, ClipOp, MODES, bounce, chat, lanes, t3k, tone};
use aquafire_studio_project::tone3000::{Kind, Sort};
use serde::Deserialize;
use serde_json::{Value, json};
use aquafire_studio_control::ui::COMMANDS;
use aquafire_studio_engine::{Command, Pos};
use std::time::Instant;

/// A tab's name for the CLI: its label in lower case, but the Sound tab stays "tone".
fn mode_key(label: &str, mode: crate::Mode) -> String {
    if mode == crate::Mode::Tone { "tone".to_string() } else { label.to_lowercase() }
}

#[derive(Deserialize, Debug)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub(crate) enum UiCmd {
    Mode { mode: String },
    SelectTrack { track: Option<Value> },
    Producer { track: Option<Value> },
    SelectGroup { group: Option<Value> },
    Select { track: Value, from: Pos, to: Option<Pos> },
    ClearSelection,
    RangeAllTracks { on: bool },
    Clip { op: String },
    KitView { open: bool },
    Fold { card: String, open: Option<bool> },
    #[serde(alias = "note_editor")]
    DrumEditor { open: Option<bool>, track: Option<Value>, grid: Option<String>, zoom: Option<f32>, follow: Option<bool>, paint: Option<bool>, used_only: Option<bool>, bar: Option<f64> },
    TabView { open: Option<bool>, track: Option<Value>, zoom: Option<f32>, follow: Option<bool>, bar: Option<f64> },
    PitchView { open: Option<bool>, track: Option<Value>, zoom: Option<f32>, row: Option<f32>, follow: Option<bool>, bar: Option<f64>, low: Option<String>, repeat_from: Option<f64>, repeat_to: Option<f64>, repeat: Option<bool> },
    Tuner { open: bool },
    VolumeLine { open: bool },
    ToneBlock { block: String },
    ToneTab { tab: String },
    ToneLibrary { tab: Option<String>, search: Option<String>, starred_only: Option<bool>, cab_slot: Option<String> },
    ImportList { open: bool },
    Songs { open: Option<bool>, album: Option<String>, find: Option<String>, add: Option<bool> },
    AddTrackForm { open: bool },
    SongWidth { px: f32 },
    Snap { to: aquafire_studio_model::Snap },
    Play,
    Stop,
    Record,
    Locate { at: Pos },
    PrevSection,
    NextSection,
    Click { on: Option<bool> },
    Repeat { on: Option<bool> },
    Volume { db: f32 },
    Headphones {
        #[serde(rename = "use")]
        listen: Option<String>,
        add: Option<String>,
        remove: Option<String>,
        rename: Option<String>,
        to: Option<String>,
    },
    HeadphoneEq {
        name: Option<String>,
        on: Option<bool>,
        preamp_db: Option<f32>,
        bands: Option<Vec<aquafire_studio_model::EqBand>>,
        band: Option<usize>,
        kind: Option<String>,
        hz: Option<f32>,
        db: Option<f32>,
        q: Option<f32>,
        band_on: Option<bool>,
        #[serde(default)]
        remove: bool,
        #[serde(default)]
        clear: bool,
        #[serde(default)]
        fit_preamp: bool,
    },
    HeadphoneFile { name: Option<String>, read: Option<String>, write: Option<String> },
    UiScale { percent: f32 },
    Buffer { mode: String, frames: u32 },
    Output { device: String },
    Input { port: String },
    ResetGlitches,
    ChatSend { text: String },
    ChatStop,
    ChatUnqueue {
        #[serde(default)]
        index: Option<usize>,
    },
    ChatNew,
    AssistantModel { model: String },
    ChatOpen { open: bool },
    ChatUndoLast,
    Bounce,
    BounceTrack { track: Value },
    ToneRescan,
    Star { path: String },
    T3kSignIn,
    T3kSignOut,
    T3kSearch { query: Option<String>, sort: Option<String>, kind: Option<String>, page: Option<u32> },
    T3kDownload { id: u64, all: Option<bool> },
    DrumHit { note: u8, velocity: Option<u8>, track: Option<Value> },
    DrumWindow { open: bool, track: Option<Value> },
    KeyPlay { note: u8, velocity: Option<u8>, ms: Option<u64>, track: Option<Value> },
    KeysSounds { synth: Option<String>, find: Option<String>, track: Option<Value> },
    KeysControls { synth: Option<String>, track: Option<Value> },
    Undo,
}

const BLOCK_NAMES: [(&str, tone::Block); 12] = [
    ("io", tone::Block::Io),
    ("gate", tone::Block::Gate),
    ("comp", tone::Block::Comp),
    ("boost", tone::Block::Boost),
    ("phaser", tone::Block::Phaser),
    ("pedal", tone::Block::Pedal),
    ("amp", tone::Block::Amp),
    ("eq", tone::Block::Eq),
    ("cab", tone::Block::Cab),
    ("spread", tone::Block::Spread),
    ("echo", tone::Block::Echo),
    ("room", tone::Block::Room),
];
const TONE_TABS: [(&str, tone::Page); 6] = [("chain", tone::Page::Chain), ("front", tone::Page::Front), ("amp", tone::Page::Amp), ("cab", tone::Page::Cab), ("effects", tone::Page::Effects), ("library", tone::Page::Library)];
const TABS: [(&str, tone::LibTab); 4] = [("amps", tone::LibTab::Amps), ("pedals", tone::LibTab::Pedals), ("cabs", tone::LibTab::Cabs), ("tone3000", tone::LibTab::Tone3000)];
const SORTS: [(&str, Sort); 4] = [("downloads", Sort::Downloads), ("trending", Sort::Trending), ("newest", Sort::Newest), ("best_match", Sort::BestMatch)];
const KINDS: [(&str, Kind); 5] = [("amps", Kind::Amps), ("amp_only", Kind::AmpOnly), ("full_rig", Kind::FullRig), ("pedals", Kind::Pedals), ("cabs", Kind::Cabs)];

/// `want` looked up in a name table, or an error that lists the names.
fn pick<T: Copy>(what: &str, table: &[(&str, T)], want: &str) -> Result<T, String> {
    table
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(want.trim()))
        .map(|(_, v)| *v)
        .ok_or_else(|| format!("no {what} called {want:?}: {}", table.iter().map(|(n, _)| *n).collect::<Vec<_>>().join(", ")))
}

fn name_of<T: PartialEq>(table: &[(&'static str, T)], v: &T) -> &'static str {
    table.iter().find(|(_, x)| x == v).map(|(n, _)| *n).unwrap_or("")
}

/// Parses `{"cmd":…}`, checking first that the command exists and takes the fields given, so
/// a typo is named rather than ignored.
pub(crate) fn parse(args: &Value) -> Result<UiCmd, String> {
    let name = args.get("cmd").and_then(Value::as_str).ok_or("an app command needs \"cmd\" (`aquafire-studio-cli ctl help` lists them)")?;
    let spec = COMMANDS.iter().find(|c| c.name == name).ok_or_else(|| format!("no app command called {name:?}; `aquafire-studio-cli ctl help` lists them, and song edits go through run_commands"))?;
    if let Some(obj) = args.as_object() {
        for k in obj.keys().filter(|k| *k != "cmd") {
            if !spec.args.iter().any(|a| a.trim_end_matches('?') == k) {
                return Err(format!("{name} has no argument {k:?}; it takes: {}", if spec.args.is_empty() { "nothing".into() } else { spec.args.join(", ") }));
            }
        }
    }
    serde_json::from_value(args.clone()).map_err(|e| format!("{name}: {e}. {}", spec.help))
}

impl App {
    /// A track by name (any case) or id.
    fn track_named(&self, v: &Value) -> Result<u32, String> {
        let song = self.snap.song.as_deref().ok_or("no song is open")?;
        let want = match v {
            Value::String(s) => s.trim().to_string(),
            other => other.to_string(),
        };
        song.tracks
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(&want) || t.id.to_string() == want)
            .map(|t| t.id)
            .ok_or_else(|| format!("no track called {want:?}: {}", song.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")))
    }

    fn group_named(&self, v: &Value) -> Result<u32, String> {
        let song = self.snap.song.as_deref().ok_or("no song is open")?;
        let want = match v {
            Value::String(s) => s.trim().to_string(),
            other => other.to_string(),
        };
        song.groups
            .iter()
            .find(|g| g.name.eq_ignore_ascii_case(&want) || g.id.to_string() == want)
            .map(|g| g.id)
            .ok_or_else(|| format!("no group called {want:?}: {}", if song.groups.is_empty() { "the song has no groups".into() } else { song.groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>().join(", ") }))
    }

    fn bar_of(&self, p: &Pos) -> Result<f64, String> {
        let song = self.snap.song.as_deref().ok_or("no song is open")?;
        Ok(song.s_to_bar(aquafire_studio_engine::resolve_pos(song, p)?))
    }

    /// The drum player of `track` (default: the selected track).
    fn drum_player(&self, track: Option<&Value>) -> Result<std::sync::Arc<aquafire_studio_engine::instrument::Player>, String> {
        let id = match track {
            Some(v) => self.track_named(v)?,
            None => self.selected_track.ok_or("no track is selected; name one with track=")?,
        };
        self.engine
            .try_lock()
            .ok()
            .and_then(|e| e.player(id).cloned())
            .or_else(|| self.drums.player.clone().filter(|_| self.drums.player_for == Some(id)))
            .ok_or_else(|| "that track has no drum kit loaded".to_string())
    }

    /// The synth named, or the one `track` (default: the selected track) plays.
    fn keys_synth(&self, synth: Option<&str>, track: Option<&Value>) -> Result<aquafire_studio_model::KeysSynth, String> {
        if let Some(n) = synth {
            return aquafire_studio_model::KeysSynth::find(n).ok_or_else(|| format!("synth is organ, obxf, surge, odin or vitrum, not {n}"));
        }
        let id = match track {
            Some(v) => self.track_named(v)?,
            None => self.selected_track.ok_or("give synth=, or track=, or select a keyboard track")?,
        };
        match self.snap.song.as_deref().and_then(|s| s.track(id)).and_then(|t| t.midi.as_ref()).map(|m| &m.instrument) {
            Some(aquafire_studio_model::Instrument::Keys { synth, .. }) => Ok(*synth),
            _ => Err("that is not a keyboard track: give synth=organ, obxf, surge, odin or vitrum".into()),
        }
    }

    /// Runs one app command. A command that fails the way a button would (the red message in
    /// the status bar) returns that message.
    pub(crate) fn app_command(&mut self, args: &Value) -> Result<Value, String> {
        let before = self.error.as_ref().map(|e| e.1);
        let done = self.app_command_inner(args)?;
        match &self.error {
            Some((msg, at)) if Some(*at) != before => Err(msg.clone()),
            _ => Ok(done),
        }
    }

    fn app_command_inner(&mut self, args: &Value) -> Result<Value, String> {
        // Bounce settings change only the fields given, so they're merged rather than parsed.
        if args.get("cmd").and_then(Value::as_str) == Some("bounce_settings") {
            let mut v = serde_json::to_value(self.bounce_opts()).map_err(|e| e.to_string())?;
            for (k, x) in args.as_object().into_iter().flatten().filter(|(k, _)| *k != "cmd") {
                if v.get(k).is_none() {
                    return Err(format!("bounce settings have no {k:?}; they are: {}", v.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>().join(", ")).unwrap_or_default()));
                }
                v[k] = x.clone();
            }
            let o: aquafire_studio_engine::bounce::Options = serde_json::from_value(v.clone()).map_err(|e| format!("bounce settings: {e}"))?;
            self.bounce_action(bounce::Action::Set(o));
            return Ok(json!({ "bounce": v }));
        }
        let cmd = parse(args)?;
        let ctx = self.repaint.lock().ok().and_then(|g| g.clone());
        match cmd {
            UiCmd::Mode { mode } => {
                let i = MODES.iter().position(|(n, m)| n.eq_ignore_ascii_case(mode.trim()) || mode_key(n, *m).eq_ignore_ascii_case(mode.trim()) || (*m == crate::Mode::Tone && mode.trim().eq_ignore_ascii_case("selected track")) || (*m == crate::Mode::Chat && mode.trim().eq_ignore_ascii_case("chat"))).ok_or_else(|| format!("no mode called {mode:?}: tone (the Sound tab), arrange, practice, record, mix or chat"))?;
                self.mode = MODES[i].1;
            }
            UiCmd::Producer { track } => {
                let id = track.as_ref().map(|t| self.track_named(t)).transpose()?;
                let song = self.snap.song.clone().ok_or("no song is open")?;
                if let Some(id) = id
                    && !song.track(id).is_some_and(crate::producer::gradable)
                {
                    return Err("the producer works on a recorded track with takes, or on the whole song (no track)".into());
                }
                self.producer.sync(self.snap.song_dir.as_deref(), &song, self.selected_track);
                self.producer.scope = id;
                self.show_chat(true);
            }
            UiCmd::SelectTrack { track } => {
                self.selected_group = None;
                self.selected_track = track.as_ref().map(|t| self.track_named(t)).transpose()?;
            }
            UiCmd::SelectGroup { group } => {
                self.selected_track = None;
                self.selected_group = group.as_ref().map(|g| self.group_named(g)).transpose()?;
            }
            UiCmd::Select { track, from, to } => {
                let id = self.track_named(&track)?;
                let song = self.snap.song.clone().ok_or("no song is open")?;
                let a = self.bar_of(&from)?;
                let b = to.as_ref().map(|p| self.bar_of(p)).transpose()?.unwrap_or(a);
                let (a, b) = (a.min(b), a.max(b));
                self.selection = Some(lanes::Selection { track: id, a_s: song.bar_to_s(a), b_s: song.bar_to_s(b) });
            }
            UiCmd::ClearSelection => self.selection = None,
            UiCmd::RangeAllTracks { on } => self.range_all_tracks = on,
            UiCmd::Clip { op } => {
                let op = match op.trim().to_ascii_lowercase().as_str() {
                    "split" => ClipOp::SplitAtPlayhead,
                    "remove" | "delete" => ClipOp::Remove,
                    "mute" | "toggle_mute" => ClipOp::ToggleMute,
                    _ => return Err(format!("no clip op {op:?}: split, remove or mute")),
                };
                if self.selection.is_none() && !matches!(op, ClipOp::SplitAtPlayhead) {
                    return Err("nothing is selected; select a clip or range first".into());
                }
                self.clip_op(op);
            }
            UiCmd::KitView { open } => {
                if open && !self.snap.song.as_deref().is_some_and(|s| self.selected_track.and_then(|id| s.track(id)).is_some_and(|t| t.midi.is_some())) {
                    return Err("the Kit view shows the selected drum track: select_track a drum track first".into());
                }
                self.show_kit(open);
            }
            UiCmd::Fold { card, open } => {
                let key = card.trim().to_lowercase();
                if key.is_empty() {
                    return Err("fold needs a card's title, as it reads on the card: \"pads\", \"what changed\"".into());
                }
                match open {
                    Some(o) => self.saved.folds.insert(key, o),
                    None => self.saved.folds.remove(&key),
                };
                self.folds_set = true;
                self.saved.store();
            }
            UiCmd::DrumEditor { open, track, grid, zoom, follow, paint, used_only, bar } => {
                if open != Some(false) {
                    let id = match &track {
                        Some(v) => Some(self.track_named(v)?),
                        None => self.roll.open.or(self.selected_track),
                    };
                    let song = self.snap.song.as_deref().ok_or("no song is open")?;
                    let id = id.filter(|id| song.track(*id).is_some_and(|t| t.is_midi())).ok_or("the note editor edits a drum or keyboard track: give track=, or select_track one first")?;
                    if open == Some(true) || track.is_some() || self.roll.open.is_some() {
                        self.tab.show(None);
                        self.pitch.show(None);
                        self.roll.show(Some(id));
                    } else {
                        return Err("the drum editor is closed: open=true opens it".into());
                    }
                    if let Some(g) = grid {
                        self.roll.step = crate::roll::Step::parse(&g).ok_or("grid is 1/8, 1/16, 1/32, 1/8T or 1/16T")?;
                    }
                    if let Some(z) = zoom {
                        self.roll.zoom = z.clamp(crate::roll::ZOOM_MIN, crate::roll::ZOOM_MAX);
                    }
                    if let Some(f) = follow {
                        self.roll.follow = f;
                    }
                    if let Some(x) = paint {
                        self.roll.paint = x;
                    }
                    if let Some(x) = used_only {
                        self.roll.only_used = x;
                    }
                    if let Some(b) = bar {
                        self.roll.go_to(b, song.beats_per_bar);
                    }
                } else {
                    self.roll.show(None);
                }
            }
            UiCmd::TabView { open, track, zoom, follow, bar } => {
                if open != Some(false) {
                    let id = match &track {
                        Some(v) => Some(self.track_named(v)?),
                        None => self.tab.open.or(self.selected_track),
                    };
                    let song = self.snap.song.as_deref().ok_or("no song is open")?;
                    let id = id.filter(|id| song.track(*id).is_some_and(crate::tab_track)).ok_or("the Tab view shows a guitar track: give track=, or select_track a guitar track first")?;
                    if open == Some(true) || track.is_some() || self.tab.open.is_some() {
                        self.roll.show(None);
                        self.pitch.show(None);
                        self.tab.show(Some(id));
                    } else {
                        return Err("the Tab view is closed: open=true opens it".into());
                    }
                    if let Some(z) = zoom {
                        self.tab.zoom = z.clamp(crate::tab::ZOOM_MIN, crate::tab::ZOOM_MAX);
                    }
                    if let Some(f) = follow {
                        self.tab.follow = f;
                    }
                    if let Some(b) = bar {
                        self.tab.go_to(b, song.beats_per_bar);
                    }
                } else {
                    self.tab.show(None);
                }
            }
            UiCmd::PitchView { open, track, zoom, row, follow, bar, low, repeat_from, repeat_to, repeat } => {
                if open != Some(false) {
                    let id = match &track {
                        Some(v) => Some(self.track_named(v)?),
                        None => self.pitch.open.or(self.selected_track),
                    };
                    let song = self.snap.song.as_deref().ok_or("no song is open")?;
                    let id = id.filter(|id| song.track(*id).is_some_and(|t| !t.is_midi())).ok_or("the pitch editor shows a sung audio track: give track=, or select_track one first")?;
                    if open == Some(true) || track.is_some() || self.pitch.open.is_some() {
                        self.roll.show(None);
                        self.tab.show(None);
                        self.pitch.show(Some(id));
                    } else {
                        return Err("the pitch editor is closed: open=true opens it".into());
                    }
                    if let Some(z) = zoom {
                        self.pitch.zoom = z.clamp(crate::pitch::ZOOM_MIN, crate::pitch::ZOOM_MAX);
                    }
                    if let Some(r) = row {
                        self.pitch.row = r.clamp(crate::pitch::ROW_MIN, crate::pitch::ROW_MAX);
                    }
                    if let Some(f) = follow {
                        self.pitch.follow = f;
                    }
                    if let Some(b) = bar {
                        self.pitch.go_to(b, song.beats_per_bar);
                    }
                    if let Some(l) = low {
                        self.pitch.low = aquafire_studio_model::harmony::parse_pitch(&l).ok_or("low is a pitch: \"C3\" or a MIDI number")?;
                    }
                    match (repeat_from, repeat_to, repeat) {
                        (None, None, Some(false)) => self.pitch.range = None,
                        (Some(a), Some(b), on) if on != Some(false) => {
                            if !(a.is_finite() && b.is_finite() && b > a && a >= song.s_to_bar(0.0) - 1e-6 && b <= song.s_to_bar(song.length_s) + 1e-6) {
                                return Err("the editor's repeat needs repeat_from < repeat_to, both bar numbers inside the song".into());
                            }
                            self.pitch.range = Some((a, b));
                        }
                        (None, None, _) => {}
                        _ => return Err("the editor's repeat: repeat_from and repeat_to together (bar numbers, 54.5 is half way through bar 54), or repeat=false to end it".into()),
                    }
                } else {
                    self.pitch.show(None);
                }
            }
            UiCmd::Tuner { open } => self.tuner_show(open),
            UiCmd::VolumeLine { open } => self.rides_edit = open,
            UiCmd::ToneBlock { block } => self.tone_ui.pick(pick("block", &BLOCK_NAMES, &block)?),
            UiCmd::ToneTab { tab } => self.tone_ui.page = pick("tone tab", &TONE_TABS, &tab)?,
            UiCmd::ToneLibrary { tab, search, starred_only, cab_slot } => {
                if let Some(t) = tab {
                    self.tone_ui.tab = pick("library tab", &TABS, &t)?;
                }
                if let Some(s) = search {
                    self.tone_ui.search = s;
                }
                if let Some(s) = starred_only {
                    self.tone_ui.starred_only = s;
                }
                if let Some(s) = cab_slot {
                    self.tone_ui.cab_slot = pick("cab slot", &[("a", 0usize), ("b", 1)], &s)?;
                }
            }
            UiCmd::ImportList { open } => {
                if open != self.show_import {
                    self.show_import = open;
                    if open {
                        self.zips = aquafire_studio_project::find_stem_zips(&aquafire_studio_project::default_stems_dir());
                    }
                }
            }
            UiCmd::Songs { open, album, find, add } => {
                self.songs_show(open.unwrap_or(true));
                if let Some(a) = album {
                    self.songs.album = self.albums.find(&a)?;
                }
                if let Some(f) = find {
                    self.songs.filter = f;
                    self.songs.adding = true;
                }
                if let Some(a) = add {
                    self.songs.adding = a;
                }
            }
            UiCmd::AddTrackForm { open } => {
                if open && self.add_track.is_none() {
                    self.add_track = Some(crate::AddTrackForm { kind: 0, name: crate::free_track_name(self.snap.song.as_deref(), 0) });
                } else if !open {
                    self.add_track = None;
                }
            }
            UiCmd::SongWidth { px } => {
                if !(200.0..=8000.0).contains(&px) {
                    return Err("song_width is in logical pixels, 200 to 8000".into());
                }
                self.saved.song_w = Some(px);
                self.saved.store();
            }
            UiCmd::Snap { to } => {
                self.saved.snap = to;
                self.saved.store();
            }
            UiCmd::Play => {
                if self.snap.song.is_none() {
                    return Err("no song is open".into());
                }
                if !self.transport.playing() {
                    self.quick(Command::Play);
                }
            }
            UiCmd::Stop => {
                if self.transport.playing() || self.transport.recording() || self.loading.play_waiting {
                    self.quick(Command::Stop);
                }
            }
            UiCmd::Record => {
                if self.snap.song.is_none() {
                    return Err("no song is open".into());
                }
                if self.snap.armed.is_none() && self.snap.recording.is_none() {
                    return Err("no track is armed; arm one with `ctl run '{\"cmd\":\"arm\",\"track\":NAME}'`".into());
                }
                self.record();
            }
            UiCmd::Locate { at } => {
                let bar = self.bar_of(&at)?;
                self.quick(Command::Locate { bar: bar.into() });
            }
            UiCmd::PrevSection => self.jump_section(false),
            UiCmd::NextSection => self.jump_section(true),
            UiCmd::Click { on } => {
                let now = self.snap.song.as_ref().map(|s| s.click.enabled).ok_or("no song is open")?;
                self.quick(Command::SetClick { on: on.unwrap_or(!now) });
            }
            UiCmd::Repeat { on } => self.set_repeat(on.unwrap_or(!self.transport.repeat())),
            UiCmd::Volume { db } => {
                let off = aquafire_studio_engine::render::VOLUME_OFF_DB;
                if !(off..=12.0).contains(&db) {
                    return Err(format!("volume is in dB, {off} (off) to +12"));
                }
                self.transport.set_volume_db(db);
                self.saved.volume_db = Some(self.transport.volume_db());
                self.saved.store();
            }
            UiCmd::Headphones { listen, add, remove, rename, to } => {
                if let Some(n) = add {
                    self.phones.add(&n, None)?;
                }
                if let Some(n) = rename {
                    self.phones.rename(&n, &to.ok_or("rename needs \"to\": the new name")?)?;
                } else if to.is_some() {
                    return Err("\"to\" goes with \"rename\"".into());
                }
                if let Some(n) = remove {
                    self.phones.remove(&n)?;
                }
                if let Some(n) = listen {
                    self.phones.listen(Some(&n))?;
                }
                self.phones_changed()?;
                return Ok(json!({ "headphones": self.phones_state() }));
            }
            UiCmd::HeadphoneEq { name, on, preamp_db, bands, band, kind, hz, db, q, band_on, remove, clear, fit_preamp } => {
                use aquafire_studio_model::headphones::MAX_BANDS;
                let kind = match kind {
                    Some(k) => Some(aquafire_studio_model::BandKind::parse(&k).ok_or_else(|| format!("no band kind called {k}: low_cut, low_shelf, bell, high_shelf, high_cut, notch"))?),
                    None => None,
                };
                let sr = self.snap.song.as_ref().map_or(48_000, |s| s.sample_rate);
                let h = self.phones.of_mut(name.as_deref())?;
                let mut eq = h.eq.clone();
                eq.edit(&h.name, MAX_BANDS, &aquafire_studio_model::eq::EqEdit { on, gain_db: preamp_db, bands, band, kind, hz, db, q, band_on, remove, clear })?;
                if fit_preamp {
                    let over = crate::phones::headroom_db(&eq, sr);
                    eq.gain_db = (eq.gain_db - over).clamp(-aquafire_studio_model::eq::EQ_MAX_DB, 0.0);
                }
                h.eq = eq;
                self.phones_changed()?;
                return Ok(json!({ "headphones": self.phones_state() }));
            }
            UiCmd::HeadphoneFile { name, read, write } => {
                let said = match (read, write) {
                    (Some(p), None) => self.phones_read(Some(name.as_deref().unwrap_or("")), std::path::Path::new(&p))?,
                    (None, Some(p)) => self.phones_write(name.as_deref(), std::path::Path::new(&p))?,
                    _ => return Err("give read (a file to read a tuning from) or write (a file to write it to)".into()),
                };
                return Ok(json!({ "done": said, "headphones": self.phones_state() }));
            }
            UiCmd::UiScale { percent } => {
                let s = percent / 100.0;
                if ![1.0f32, 1.25, 1.5, 1.75, 2.0].iter().any(|x| (x - s).abs() < 0.001) {
                    return Err("ui_scale is 100, 125, 150, 175 or 200".into());
                }
                let ctx = ctx.clone().ok_or("the window isn't up yet")?;
                self.scale = s;
                self.saved.scale = Some(s);
                self.saved.store();
                ctx.set_zoom_factor(s);
            }
            UiCmd::Buffer { mode, frames } => {
                if !crate::BUFFER_CHOICES.contains(&frames) {
                    return Err(format!("buffer frames are one of {:?}", crate::BUFFER_CHOICES));
                }
                match mode.trim().to_ascii_lowercase().as_str() {
                    "record" => self.saved.buffer = Some(frames),
                    "playback" | "play" => self.saved.play_buffer = Some(frames),
                    _ => return Err(format!("no buffer {mode:?}: record (Record and Tone) or playback (everywhere else)")),
                }
                self.saved.store();
                self.buffer_asked = None;
            }
            UiCmd::Output { device } => {
                let outs = self.audio.outputs();
                let d = outs
                    .iter()
                    .find(|d| d.name.eq_ignore_ascii_case(&device) || d.label.eq_ignore_ascii_case(&device))
                    .or_else(|| outs.iter().find(|d| d.label.to_lowercase().contains(&device.to_lowercase())))
                    .ok_or_else(|| format!("no playback device {device:?}: {}", outs.iter().map(|d| d.label.as_str()).collect::<Vec<_>>().join(", ")))?;
                let name = d.name.clone();
                self.audio.set_output(&name)?;
                self.saved.output = Some(name);
                self.saved.store();
                self.info = Some((format!("Playing through {}", self.audio.status().device), Instant::now()));
            }
            UiCmd::Input { port } => {
                if self.transport.recording() {
                    return Err("not while recording".into());
                }
                let ins = self.audio.inputs();
                let d = ins
                    .iter()
                    .find(|d| d.name.eq_ignore_ascii_case(&port) || d.label.eq_ignore_ascii_case(&port))
                    .or_else(|| ins.iter().find(|d| d.name.to_lowercase().ends_with(&port.to_lowercase())))
                    .ok_or_else(|| format!("no input {port:?}: {}", ins.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ")))?;
                let name = d.name.clone();
                self.audio.set_input(&name)?;
                if let Ok(mut e) = self.engine.lock()
                    && let Err(err) = e.tone.set_input(&aquafire_studio_audio::exact(&name))
                {
                    log::warn!("saving the guitar input: {err}");
                }
                self.info = Some((format!("Guitar input: {name}"), Instant::now()));
            }
            UiCmd::ResetGlitches => self.audio.reset_counters(),
            UiCmd::ChatSend { text } => self.ask(text),
            UiCmd::ChatUnqueue { index } => {
                if index.is_some_and(|i| i >= self.chat_queue.len()) {
                    return Err(format!("there are {} queued messages", self.chat_queue.len()));
                }
                self.unqueue(index);
            }
            UiCmd::ChatStop => self.stop_chat(),
            UiCmd::AssistantModel { model } => self.set_ai_model(&model)?,
            UiCmd::ChatOpen { open } => self.show_chat(open),
            UiCmd::ChatNew => {
                if self.chat_busy() {
                    return Err("the assistant is still working; chat_stop first".into());
                }
                self.chat.archive(self.chat_for.as_deref());
            }
            UiCmd::ChatUndoLast => {
                if !self.can_undo_last_turn() {
                    return Err("there's no assistant turn to undo".into());
                }
                self.undo_last_turn();
            }
            UiCmd::Bounce => {
                if self.snap.song.is_none() {
                    return Err("no song is open".into());
                }
                if self.bounce_opts().folder.is_none() {
                    return Err("no bounce folder yet: set one with bounce_settings folder=PATH".into());
                }
                self.bounce_action(bounce::Action::Bounce);
            }
            UiCmd::BounceTrack { track } => {
                let id = self.track_named(&track)?;
                if self.bounce_opts().folder.is_none() {
                    return Err("no bounce folder yet: set one with bounce_settings folder=PATH".into());
                }
                self.start_track_bounce(id);
            }
            UiCmd::ToneRescan => self.scan_tone_library(),
            UiCmd::Star { path } => self.toggle_star(&path),
            UiCmd::T3kSignIn => self.t3k_action(t3k::Action::SignIn),
            UiCmd::T3kSignOut => self.t3k_action(t3k::Action::SignOut),
            UiCmd::T3kSearch { query, sort, kind, page } => {
                let st = &mut self.tone_ui.t3k;
                if let Some(q) = query {
                    st.query = q;
                }
                if let Some(s) = sort {
                    st.sort = pick("sort", &SORTS, &s)?;
                }
                if let Some(k) = kind {
                    st.kind = pick("kind", &KINDS, &k)?;
                }
                st.page = page.unwrap_or(1).max(1);
                let s = st.search();
                self.tone_ui.tab = tone::LibTab::Tone3000;
                self.t3k_action(t3k::Action::Search(s));
            }
            UiCmd::T3kDownload { id, all } => {
                let tone = self.t3k.page.as_ref().and_then(|p| p.tones.iter().find(|t| t.id == id)).cloned().ok_or("that pack isn't in the search results shown; t3k_search first")?;
                self.t3k_action(t3k::Action::Download { tone: Box::new(tone), all: all.unwrap_or(false) });
            }
            UiCmd::DrumHit { note, velocity, track } => self.drum_player(track.as_ref())?.hit(note, velocity.unwrap_or(100).min(127)),
            UiCmd::DrumWindow { open, track } => {
                let p = self.drum_player(track.as_ref())?;
                if open {
                    p.open_window()?;
                } else {
                    p.close_window();
                }
            }
            UiCmd::KeyPlay { note, velocity, ms, track } => {
                let p = self.drum_player(track.as_ref())?;
                if p.keys.is_none() {
                    return Err("that is a drum track: use drum_hit".into());
                }
                p.tap(note.min(127), velocity.unwrap_or(100).min(127), ms.unwrap_or(600));
            }
            UiCmd::KeysSounds { synth, find, track } => {
                let k = self.keys_synth(synth.as_deref(), track.as_ref())?;
                let q = find.unwrap_or_default().trim().to_lowercase();
                let all = aquafire_studio_plugins::keys::sounds(k);
                let hits: Vec<&aquafire_studio_plugins::keys::Sound> = all.iter().filter(|s| q.is_empty() || s.id.to_lowercase().contains(&q)).collect();
                // A long list is cut: narrow it with find.
                return Ok(json!({ "synth": k.id(), "sounds_in_all": all.len(), "matching": hits.len(), "sounds": hits.iter().take(200).map(|s| json!(s.id)).collect::<Vec<_>>() }));
            }
            UiCmd::KeysControls { synth, track } => {
                let k = self.keys_synth(synth.as_deref(), track.as_ref())?;
                return Ok(json!({ "synth": k.id(), "controls": aquafire_studio_plugins::keys::knobs(k).iter().map(|c| json!({ "id": c.id, "name": c.name, "group": c.group, "max": c.max, "positions": c.positions, "default": c.default })).collect::<Vec<_>>() }));
            }
            UiCmd::Undo => self.undo(),
        }
        if let Some(c) = ctx {
            c.request_repaint();
        }
        Ok(json!({ "done": args["cmd"] }))
    }

    /// What the app shows right now, apart from the song itself (`song_state` has that).
    /// The headphone tunings, for `app_state`.
    fn phones_state(&self) -> Value {
        let sr = self.snap.song.as_ref().map_or(48_000, |s| s.sample_rate);
        json!({
            "using": self.phones.using,
            "heard": self.transport.phones.on(),
            "list": self.phones.list.iter().map(|h| json!({
                "name": h.name,
                "on": h.eq.on,
                "preamp_db": h.eq.gain_db,
                "bands": h.eq.bands,
                "over_full_level_db": (crate::phones::headroom_db(&h.eq, sr).max(0.0) * 10.0).round() / 10.0,
            })).collect::<Vec<_>>(),
        })
    }

    pub(crate) fn app_state(&self) -> Value {
        let song = self.snap.song.as_deref();
        // The selected drum track, for the Kit view's profile and kit.
        // Read fresh: the Drums card only looks for them while a drum track is picked.
        let kits = aquafire_studio_plugins::find_kits(&aquafire_studio_plugins::kits_dir());
        let profiles = aquafire_studio_model::KitProfile::list(&self.snap.tone.album);
        let kit_track = song.and_then(|s| self.selected_track.and_then(|id| s.track(id))).and_then(|t| t.midi.as_ref().filter(|m| m.instrument.kit().is_some()).map(|m| (t, m)));
        let tname = |id: Option<u32>| id.and_then(|id| song.and_then(|s| s.track(id))).map(|t| t.name.clone());
        let rendering_tracks: Vec<Value> = self.rendering.iter().filter(|r| r.2.is_none()).map(|r| json!({ "track": tname(Some(r.0)), "progress": r.1 })).collect();
        let bar = |s_: f64| song.map(|s| (s.s_to_bar(s_) * 1000.0).round() / 1000.0);
        let st = self.audio.status();
        let play_s = self.play_s();
        let mode = MODES.iter().find(|(_, m)| *m == self.mode).map(|(n, m)| mode_key(n, *m));
        let chat_turns = self.chat.turns.len();
        let last = self.chat.turns.last();
        json!({
            "song": song.map(|s| &s.name),
            "song_folder": self.snap.song_dir.as_ref().map(|p| p.display().to_string()),
            "busy": self.busy,
            "loading": self.loading,
            "rendering_tracks": rendering_tracks,
            "kit_untouched": self.kit_untouched,
            "kit_without": self.kit_without,
            "message": self.error.as_ref().map(|e| e.0.clone()),
            "info": self.info.as_ref().map(|e| e.0.clone()),
            "layout": {
                "mode": mode,
                "modes": MODES.iter().map(|(n, m)| mode_key(n, *m)).collect::<Vec<_>>(),
                "track_card": tname(self.selected_track),
                "group_card": self.selected_group.and_then(|id| song.and_then(|s| s.group(id))).map(|g| g.name.clone()),
                "selection": self.selection.map(|s| json!({ "track": tname(Some(s.track)), "from_bar": bar(s.a_s), "to_bar": bar(s.b_s), "range": s.is_range() })),
                "range_all_tracks": self.range_all_tracks,
                "kit_view": self.kit_view_shows(),
                "volume_line": self.rides_edit,
                "card_folds": self.saved.folds,
                "tuner": json!({
                    "open": self.tuner_open,
                    "input": self.audio.guitar_port(),
                    "note": self.tuner_reading.map(|r| format!("{}{}", r.name(), r.octave())),
                    "cents": self.tuner_reading.map(|r| (r.cents * 10.0).round() / 10.0),
                    "hz": self.tuner_reading.map(|r| (r.hz * 100.0).round() / 100.0),
                }),
                "pitch_view": self.pitch_track().and_then(|id| song.and_then(|s| s.track(id))).map(|t| json!({
                    "track": t.name,
                    "tuned": t.tune.is_some(),
                    "notes": self.pitch.data.as_ref().map(|d| d.1.notes.len()),
                    "notes_set_by_hand": t.tune.as_ref().map(|n| n.notes.len()),
                    "zoom_px_per_beat": self.pitch.zoom,
                    "row_px_per_semitone": self.pitch.row,
                    "left_bar": song.filter(|_| self.pitch.left_beat.is_finite()).map(|s| ((1.0 + self.pitch.left_beat / s.beats_per_bar as f64) * 100.0).round() / 100.0),
                    "lowest_pitch": Some(self.pitch.low).filter(|l| l.is_finite()).map(|l| aquafire_studio_model::harmony::pitch_text(l.round())),
                    "follow": self.pitch.follow,
                    "repeat": self.pitch.range.map(|(a, b)| json!({ "from_bar": a, "to_bar": b })),
                    "song_loop_kept": self.pitch.kept.flatten().map(|(a, b)| json!({ "from_bar": a, "to_bar": b })),
                })),
                "tab_view": self.tab_track().and_then(|id| song.and_then(|s| s.track(id))).map(|t| json!({
                    "track": t.name,
                    "has_tab": t.tab.is_some(),
                    "zoom_px_per_beat": self.tab.zoom,
                    "left_bar": song.filter(|_| self.tab.left_beat.is_finite()).map(|s| ((1.0 + self.tab.left_beat / s.beats_per_bar as f64) * 100.0).round() / 100.0),
                    "follow": self.tab.follow,
                })),
                "drum_editor": self.roll_track().and_then(|id| song.and_then(|s| s.track(id))).map(|t| json!({
                    "track": t.name,
                    "kind": if t.is_keys() { "keys" } else { "drums" },
                    "new_note_beats": if t.is_keys() { Some(if self.roll.len_beats > 0.0 { self.roll.len_beats } else { self.roll.step.beats() }) } else { None },
                    "grid": self.roll.step.label(),
                    "zoom_px_per_beat": self.roll.zoom,
                    "top_bar": song.filter(|_| self.roll.top_beat.is_finite()).map(|s| ((1.0 + self.roll.top_beat / s.beats_per_bar as f64) * 100.0).round() / 100.0),
                    "follow": self.roll.follow,
                    "paint": self.roll.paint,
                    "used_only": self.roll.only_used,
                    "selected": self.roll.sel.iter().map(|(t_s, key)| json!({ "bar": bar(*t_s), "key": key })).collect::<Vec<_>>(),
                    "drums": if t.is_keys() { Vec::new() } else { crate::roll::columns(kits.iter().find(|k| t.midi.as_ref().is_some_and(|m| m.instrument.kit() == Some(&k.file))), t.notes(), self.roll.only_used).iter().map(|c| json!({ "name": c.name, "key": c.key, "keys": c.keys, "hits": t.notes().iter().filter(|n| c.keys.contains(&n.key)).count() })).collect::<Vec<_>>() },
                })),
                "import_list": self.show_import,
                "songs": json!({
                    "open": self.songs.open,
                    "album": self.albums.albums.get(self.songs.album).map(|a| a.name.clone()),
                    "find": self.songs.filter,
                    "add": self.songs.adding,
                }),
                "add_track_form": self.add_track.is_some(),
                "song_width": self.saved.song_w,
                "snap": self.saved.snap,
            },
            "tone_page": {
                "tone": self.snap.tone.tone.name,
                "tones": self.library.as_ref().map(|l| l.tones.clone()).unwrap_or_default(),
                "tab": name_of(&TONE_TABS, &self.tone_ui.page),
                "block": name_of(&BLOCK_NAMES, &self.tone_ui.sel),
                "library_tab": name_of(&TABS, &self.tone_ui.tab),
                "search": self.tone_ui.search,
                "starred_only": self.tone_ui.starred_only,
                "cab_slot": if self.tone_ui.cab_slot == 1 { "b" } else { "a" },
                "starred": self.starred,
                "scanning": self.scanning,
            },
            "transport": {
                "playing": self.transport.playing(),
                "recording": self.transport.recording(),
                "seconds": (play_s * 1000.0).round() / 1000.0,
                "bar": bar(play_s),
                "bar_beat": song.map(|s| { let (b, bt) = s.bar_beat(play_s); format!("{}.{bt}", b.max(0)) }),
                "loop_bars": self.snap.loop_bars,
                "click": song.map(|s| s.click.enabled),
                "click_db": song.map(|s| s.click.gain_db),
                "armed": tname(self.snap.armed),
                "tone_track": tname(self.snap.tone_track.map(|t| t.0)),
                "tone_track_has_own": self.snap.tone_track.is_some_and(|t| t.1),
                "retoning_tracks": self.snap.retoning.iter().map(|id| tname(Some(*id))).collect::<Vec<_>>(),
                "live_tracks": self.snap.live.iter().map(|id| tname(Some(*id))).collect::<Vec<_>>(),
                "recording_track": tname(self.snap.recording),
                "volume_db": self.transport.volume_db(),
                "headphones": self.phones_state(),
                "repeat": self.transport.repeat(),
            },
            "settings": {
                "ui_scale": (self.scale * 100.0).round(),
                "buffer_record": self.rec_frames(),
                "buffer_playback": self.play_frames(),
                "buffer_choices": crate::BUFFER_CHOICES,
            },
            "audio": {
                "running": st.running,
                "device": st.device,
                "sample_rate": st.sample_rate,
                "buffer_now": st.buffer,
                "slowest_callback_us": st.max_callback_us,
                "late_callbacks": st.late_callbacks,
                "callbacks": st.callbacks,
                "glitches": st.xruns,
                "output": self.audio.output_device(),
                "outputs": self.audio.outputs().iter().map(|d| json!({ "name": d.name, "label": d.label })).collect::<Vec<_>>(),
                "input": self.audio.guitar_port(),
                "inputs": self.audio.inputs().iter().map(|d| d.name.clone()).collect::<Vec<_>>(),
                "error": st.error,
            },
            "producer": self.snap.song.as_deref().map(|s| json!({ "song": s.name, "track": self.producer.track(s).map(|t| t.name.clone()), "working_on": self.producer.about(s) })),
            "assistant": {
                "busy": self.chat_busy(),
                "queued": self.chat_queue.iter().collect::<Vec<_>>(),
                "model": self.ai.model,
                "models": aquafire_studio_ai::MODELS.iter().map(|m| m.0).collect::<Vec<_>>(),
                "open": self.mode == crate::Mode::Chat,
                "turns": chat_turns,
                "last_request": last.map(|t| t.request.clone()),
                "last_state": last.map(|t| match &t.state { chat::State::Running => "running".to_string(), chat::State::Done => "done".into(), chat::State::Stopped => "stopped".into(), chat::State::Failed(e) => format!("failed: {e}") }),
                "can_undo_last": self.can_undo_last_turn(),
            },
            "bounce": {
                "settings": self.bouncing.opts.as_ref().map(|o| serde_json::to_value(o).unwrap_or_default()),
                "running": self.bouncing.running,
                "progress": self.bouncing.progress.load(std::sync::atomic::Ordering::Relaxed),
                "last": self.bouncing.last.as_ref().map(|r| match r { Ok(rep) => json!({ "ok": format!("{rep:?}") }), Err(e) => json!({ "error": e }) }),
            },
            "tone3000": {
                "signed_in": self.t3k.signed_in,
                "signing_code": self.t3k.signing.as_ref().map(|s| s.0.clone()),
                "searching": self.t3k.searching,
                "error": self.t3k.error,
                "results": self.t3k.page.as_ref().map(|p| p.tones.iter().map(|t| json!({ "id": t.id, "title": t.title, "creator": t.creator })).collect::<Vec<_>>()),
            },
            "keys": {
                "presets": aquafire_studio_model::KeysPreset::list(&self.snap.tone.album).iter().map(|p| json!({ "name": p.name, "synth": p.synth.id(), "sound": p.sound, "controls_set": p.set.len() })).collect::<Vec<_>>(),
                "synths": aquafire_studio_model::KeysSynth::ALL.iter().map(|k| json!({ "id": k.id(), "name": k.label(), "sounds": aquafire_studio_plugins::keys::sounds(*k).len(), "controls": aquafire_studio_plugins::keys::knobs(*k).len() })).collect::<Vec<_>>(),
                "tracks": song.map(|s| s.tracks.iter().filter_map(|t| match t.midi.as_ref().map(|m| &m.instrument) {
                    Some(aquafire_studio_model::Instrument::Keys { synth, sound, set }) => {
                        let p = self.engine.try_lock().ok().and_then(|e| e.player(t.id).cloned());
                        let knobs = aquafire_studio_plugins::keys::knobs(*synth);
                        let values = aquafire_studio_plugins::keys::values(*synth, sound, set).unwrap_or_default();
                        // The organ's controls are few: all of them. A synth's: the ones moved.
                        let shown = knobs.iter().zip(&values).filter(|(k, _)| *synth == aquafire_studio_model::KeysSynth::Organ || set.contains_key(&k.id));
                        Some(json!({
                            "name": t.name, "synth": synth.id(), "sound": sound, "set": set, "notes": t.notes().len(),
                            "status": p.as_ref().map(|p| format!("{:?}", p.status()).to_lowercase()),
                            "error": p.as_ref().map(|p| p.error()).filter(|e| !e.is_empty()),
                            "controls": shown.map(|(k, v)| (k.id.clone(), json!(k.positions.get(v.round() as usize).map_or(json!(v), |p| json!(p))))).collect::<serde_json::Map<String, Value>>(),
                        }))
                    }
                    _ => None,
                }).collect::<Vec<_>>()),
            },
            "drums": {
                "patterns": aquafire_studio_model::Pattern::list(&self.snap.tone.album).iter().map(|p| json!({ "name": p.name, "bars": p.bars, "beats_per_bar": p.beats_per_bar, "hits": p.notes.len() })).collect::<Vec<_>>(),
                "feels": aquafire_studio_model::FEEL_PRESETS.iter().map(|(id, name, about)| json!({ "id": id, "name": name, "about": about })).collect::<Vec<_>>(),
                "kits": kits.iter().map(|k| json!({ "name": k.name, "file": k.file.display().to_string() })).collect::<Vec<_>>(),
                "kit_profiles": profiles.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
                "kit_setups": aquafire_studio_model::KitSetup::ALL.iter().map(|k| json!({ "id": k.id(), "name": k.name(), "about": k.about() })).collect::<Vec<_>>(),
                "room_sizes": aquafire_studio_model::RoomSize::ALL.iter().map(|r| r.id()).collect::<Vec<_>>(),
                "mic_models": aquafire_studio_model::MicModel::ALL.iter().map(|m| json!({ "id": m.id(), "name": m.name(), "about": m.about() })).collect::<Vec<_>>(),
                "track": kit_track.map(|(t, m)| {
                    let kit = m.instrument.kit().cloned().unwrap_or_default();
                    let kit = &kit;
                    let saved = m.profile.as_deref().and_then(|n| profiles.iter().find(|p| p.name.eq_ignore_ascii_case(n)));
                    json!({
                        "name": t.name,
                        "kit": kits.iter().find(|k| &k.file == kit).map(|k| k.name.clone()).unwrap_or_else(|| m.instrument.label()),
                        "profile": m.profile,
                        "hits": t.notes().len(),
                        "nudged": t.notes().iter().filter(|n| n.nudge_ms != 0.0).count(),
                        "feel": json!({ "preset": m.feel.preset_name(), "settings": m.feel }),
                        "profile_changed": m.profile.is_some() && saved.is_none_or(|p| p.mix != m.mix || &p.kit != kit),
                        "mics": kits.iter().find(|k| &k.file == kit).map(|k| k.channels.iter().zip(m.mix.mics.iter()).enumerate().map(|(at, (name, x))| json!({
                            "share": self.kit_cmp.shares.and_then(|s| s.get(at).copied()),
                            "mic": name, "level": x.level, "mute": x.mute, "solo": x.solo, "flip": x.flip, "pan": x.pan,
                            "model": x.model.map_or("kit", |x| x.id()),
                            "distance": x.distance, "position": x.position,
                            "place": x.place_text(aquafire_studio_model::MicKind::of(name)),
                        })).collect::<Vec<_>>()),
                        "bus": { "drive": m.mix.bus.drive, "smash": m.mix.bus.smash, "room_m": m.mix.bus.room_m, "width": m.mix.bus.width, "room_size": m.mix.bus.room_size.id() },
                        "changes": kits.iter().find(|k| &k.file == kit).map(|k| m.mix.changes(&k.channels)),
                    })
                }),
                "focus": self.kit_cmp.focus,
                "focus_status": self.kit_cmp.status,
                "report": self.kit_cmp.report,
                "has_before": self.kit_cmp.has_before,
                "window_open": self.drums.player.as_ref().map(|p| p.window_open()),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every command in the help table is one the app takes (the table's example parses).
    #[test]
    fn every_listed_command_parses() {
        for c in COMMANDS {
            if c.name == "bounce_settings" {
                continue;
            }
            let v: Value = serde_json::from_str(c.example).unwrap();
            parse(&v).unwrap_or_else(|e| panic!("{}: {e}", c.example));
        }
    }

    #[test]
    fn mistakes_are_named() {
        assert!(parse(&json!({ "cmd": "mode", "mod": "tone" })).unwrap_err().contains("no argument \"mod\""));
        assert!(parse(&json!({ "cmd": "frob" })).unwrap_err().contains("no app command"));
        assert!(parse(&json!({ "cmd": "volume", "db": "loud" })).unwrap_err().starts_with("volume:"));
        assert!(pick("block", &BLOCK_NAMES, "amp").is_ok());
        assert!(pick("block", &BLOCK_NAMES, "amps").unwrap_err().contains("gate"));
    }
}

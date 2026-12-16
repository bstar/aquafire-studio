//! The Aquafire Studio song document.
//!
//! A [`Song`] is plain data: what is saved in `song.aquafire-studio.json`, what the engine renders, what
//! the UI draws and what the assistant reads. Decoded audio is not part of it (the engine keeps
//! that next to it); tracks refer to their files by a path relative to the song folder.
//!
//! Time model (M1): one fixed tempo and meter for the whole song, and a bar-1 offset that says
//! where the first downbeat falls in the stems. Bars are numbered from 1.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// File name of the song document inside a song folder.
pub const SONG_FILE: &str = "song.aquafire-studio.json";
/// Folder (inside the song folder) that holds the song's audio.
pub const AUDIO_DIR: &str = "audio";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{path}: {source}")]
    Json { path: PathBuf, source: serde_json::Error },
}

/// What a track is for; it decides its colour and default place in the lane order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Drums,
    Bass,
    Guitar,
    Keys,
    Synth,
    LeadVocal,
    BackingVocal,
    Percussion,
    Strings,
    Other,
}

impl Role {
    /// Best guess from a stem's file name ("2 Drums.wav", "Breed Not Like Me (Cover) (Bass).wav").
    pub fn from_stem_name(name: &str) -> Role {
        let n = name.to_lowercase();
        if n.contains("backing") {
            Role::BackingVocal
        } else if n.contains("vocal") || n.contains("vox") {
            Role::LeadVocal
        } else if n.contains("drum") {
            Role::Drums
        } else if n.contains("percussion") {
            Role::Percussion
        } else if n.contains("bass") {
            Role::Bass
        } else if n.contains("guitar") {
            Role::Guitar
        } else if n.contains("keyboard") || n.contains("keys") || n.contains("piano") {
            Role::Keys
        } else if n.contains("synth") {
            Role::Synth
        } else if n.contains("string") {
            Role::Strings
        } else {
            Role::Other
        }
    }

    /// Lane order: rhythm section first, vocals last (as in the design baseline).
    pub fn order(self) -> u8 {
        match self {
            Role::Drums => 0,
            Role::Percussion => 1,
            Role::Bass => 2,
            Role::Guitar => 3,
            Role::Keys => 4,
            Role::Synth => 5,
            Role::Strings => 6,
            Role::Other => 7,
            Role::LeadVocal => 8,
            Role::BackingVocal => 9,
        }
    }
}

/// Where a track's audio came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// An imported stem (a reference part until it is replaced).
    Stem,
    /// Recorded in Aquafire Studio.
    Recorded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: u32,
    pub name: String,
    pub role: Role,
    pub source: Source,
    /// Audio file relative to the song folder (`audio/Drums.wav`). Empty for a track made in
    /// Aquafire Studio: its audio is all takes.
    #[serde(default)]
    pub file: PathBuf,
    pub gain_db: f32,
    /// Left/right position: −1 is hard left, 0 centre, +1 hard right.
    #[serde(default)]
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    /// The parts of the file that play, in time order and never overlapping. `None` (a song
    /// saved before clips existed) means the whole file from 0 s; the engine fills it in when
    /// the song opens. An empty list is a track with everything cut out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clips: Option<Vec<Clip>>,
    /// Everything recorded on this track, oldest first. Clips play from a take by its id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<Take>,
    /// The [`Group`] this track is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<u32>,
    /// A MIDI track: notes played by an instrument instead of audio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub midi: Option<Midi>,
    /// Tablature for what this track plays ([`Tab`]), written by the assistant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<Tab>,
    /// This track's own guitar tone: a whole copy of the settings, changed without touching
    /// the album's saved tones or any other track. `None` plays the shared tone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<tone::Tone>,
    /// The track's parametric EQ, after everything else it does and before its fader.
    #[serde(default, skip_serializing_if = "Eq::is_unset")]
    pub eq: Eq,
    /// The track's tape machine, before its EQ.
    #[serde(default, skip_serializing_if = "Tape::is_unset")]
    pub tape: Tape,
    /// Volume rides, the compressor and the reverb send.
    #[serde(default, skip_serializing_if = "Strip::is_unset")]
    pub strip: Strip,
    /// The stem this recorded track is measured against when its takes are graded
    /// ([`grade`]): the id of that track.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<u32>,
    /// The interface input (1, 2, …) this track records from as it is: a microphone or a
    /// line, with no guitar tone. `None`: the guitar input, through the tone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_in: Option<u8>,
    /// A harmony track: what it sings, so it can be changed and sung again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harmony: Option<harmony::Harmony>,
    /// Pitch correction: the track plays with its notes moved to another track's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tune: Option<harmony::Tune>,
    /// How its takes measured up, one per graded take.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grades: Vec<Grade>,
    /// Critiques dismissed on this track: what its takes are not held to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dismissed: Vec<Dismissal>,
}

/// The notes of a MIDI track and what plays them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Midi {
    pub instrument: Instrument,
    /// In time order.
    #[serde(default)]
    pub notes: Vec<Note>,
    /// The musician's level and EQ per drum, on top of the kit's built-in mix.
    #[serde(default, skip_serializing_if = "KitMix::is_flat")]
    pub mix: KitMix,
    /// The kit profile ([`KitProfile`]) or, on a keyboard track, the keyboard preset
    /// ([`KeysPreset`]) last opened or saved here, by name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// How the written notes are played ([`Feel`]): never written into them.
    #[serde(default, skip_serializing_if = "Feel::is_off")]
    pub feel: Feel,
}

/// The drums a kit's mix has controls for, in [`KitMix::parts`] order.
pub const KIT_PARTS: [&str; 6] = ["Kick", "Snare", "Toms", "Cymbals", "Overheads", "Room"];

/// Level and three-band EQ for one drum, all in dB (0 = as the kit's mix has it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct PartMix {
    #[serde(default)]
    pub level: f32,
    #[serde(default)]
    pub low: f32,
    #[serde(default)]
    pub mid: f32,
    #[serde(default)]
    pub high: f32,
}

impl PartMix {
    pub fn values(&self) -> [f32; 4] {
        [self.level, self.low, self.mid, self.high]
    }
}

/// The kind of space a drum reverb makes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReverbKind {
    /// A small live room: strong early reflections, short and dense.
    Room,
    /// A bright, smooth plate (the classic snare reverb).
    #[default]
    Plate,
    /// A big hall: long and wide.
    Hall,
    /// An echo chamber: between a room and a hall, bright.
    Chamber,
    /// A big room cut off by a gate (the 80s snare); `decay_s` is how long the gate stays open.
    Gated,
}

impl ReverbKind {
    pub const ALL: [ReverbKind; 5] = [ReverbKind::Room, ReverbKind::Plate, ReverbKind::Hall, ReverbKind::Chamber, ReverbKind::Gated];
    pub fn label(self) -> &'static str {
        match self {
            ReverbKind::Room => "Room",
            ReverbKind::Plate => "Plate",
            ReverbKind::Hall => "Hall",
            ReverbKind::Chamber => "Chamber",
            ReverbKind::Gated => "Gated",
        }
    }
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|k| *k == self).unwrap_or(1)
    }
    /// A good decay (or gate time) and pre-delay to start from when picked.
    pub fn defaults(self) -> (f32, f32) {
        match self {
            ReverbKind::Room => (0.8, 5.0),
            ReverbKind::Plate => (1.6, 15.0),
            ReverbKind::Hall => (2.8, 25.0),
            ReverbKind::Chamber => (1.3, 10.0),
            ReverbKind::Gated => (0.3, 0.0),
        }
    }
    pub fn parse(s: &str) -> Option<ReverbKind> {
        let n = s.trim().to_lowercase();
        Self::ALL.into_iter().find(|k| k.label().to_lowercase() == n || (n.starts_with("gate") && *k == ReverbKind::Gated))
    }
}

/// A reverb on the kit, fed mostly by the snare and toms.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrumReverb {
    pub kind: ReverbKind,
    /// 0 off … 1 a lot.
    pub amount: f32,
    /// The tail's decay (for Gated: how long the gate stays open).
    pub decay_s: f32,
    pub predelay_ms: f32,
    /// 0 dark … 1 bright.
    pub tone: f32,
}

impl Default for DrumReverb {
    fn default() -> DrumReverb {
        DrumReverb { kind: ReverbKind::Plate, amount: 0.0, decay_s: 1.6, predelay_ms: 15.0, tone: 0.5 }
    }
}

impl DrumReverb {
    /// [amount, decay, pre-delay, tone, kind index], as the kit's mix takes them.
    pub fn values(&self) -> [f32; 5] {
        [self.amount, self.decay_s, self.predelay_ms, self.tone, self.kind.index() as f32]
    }
}

/// How one drum's hits are shaped, on top of its level and EQ.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DrumShape {
    /// The front of each hit, dB: up for more crack, down to soften (−12…+12).
    pub attack: f32,
    /// The ring after each hit, dB: up for a longer, fatter drum, down for a tight one (−12…+12).
    pub sustain: f32,
    /// A narrow band to cut a ring (or bring out a tone): its frequency in Hz (60…12000)…
    pub ring_hz: f32,
    /// …and its cut or boost in dB (−24…+12).
    pub ring_db: f32,
    /// How much more or less of it goes to the reverb, dB (0 = the kit's own balance).
    pub send: f32,
    /// A gate on its mics, 0 off … 1 shut tight between hits: keeps the other drums out.
    pub gate: f32,
    /// A compressor on the drum, 0 off … 1 hard: evens its hits out and brings up their body
    /// (its level is made up, so it gets denser, not quieter).
    pub squeeze: f32,
}

impl Default for DrumShape {
    fn default() -> DrumShape {
        DrumShape { attack: 0.0, sustain: 0.0, ring_hz: 400.0, ring_db: 0.0, send: 0.0, gate: 0.0, squeeze: 0.0 }
    }
}

impl DrumShape {
    pub fn values(&self) -> [f32; 7] {
        [self.attack, self.sustain, self.ring_hz, self.ring_db, self.send, self.gate, self.squeeze]
    }
}

/// One of the kit's microphones in the mix.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MicMix {
    /// dB on top of the kit's own balance (−60…+12).
    pub level: f32,
    pub mute: bool,
    pub solo: bool,
    /// Polarity flipped against the kit's own.
    pub flip: bool,
    /// Where it sits, −1 left … +1 right; none is the kit's own place.
    pub pan: Option<f32>,
    /// The microphone it sounds like; none is the kit's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<MicModel>,
    /// How far it stands from its drum: −1 as near as it goes … 0 the kit's own … +1 as far
    /// (an overhead's height). See [`MicMix::metres`].
    pub distance: f32,
    /// Where on the drum it points: −1 the middle of the head … 0 the kit's own … +1 its edge.
    pub position: f32,
}

/// What kind of mic a channel is, for where it can stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicKind {
    Close,
    Overhead,
    Room,
}

impl MicKind {
    /// The kind of the mic channel called `name` ("SnareTop", "OHLeft", "AmbRight"…).
    pub fn of(name: &str) -> MicKind {
        let n = name.to_lowercase();
        if n.contains("amb") || n.contains("room") {
            MicKind::Room
        } else if n.starts_with("oh") || n.contains("overhead") {
            MicKind::Overhead
        } else {
            MicKind::Close
        }
    }
}

impl MicMix {
    /// A distance setting (−1…1) in metres: a close mic 2 cm … 8 cm … 40 cm from the head, an
    /// overhead 0.6 m … 1.2 m … 2 m above the kit.
    pub fn metres(kind: MicKind, distance: f32) -> f32 {
        let d = distance.clamp(-1.0, 1.0);
        match kind {
            MicKind::Close => 0.08 * if d < 0.0 { 4f32.powf(d) } else { 5f32.powf(d) },
            MicKind::Overhead => 1.2 * if d < 0.0 { 2f32.powf(d) } else { (5.0f32 / 3.0).powf(d) },
            MicKind::Room => 0.0,
        }
    }
    /// The distance setting for `metres` (the inverse of [`MicMix::metres`]).
    pub fn distance_of(kind: MicKind, metres: f32) -> f32 {
        let (own, near, far): (f32, f32, f32) = match kind {
            MicKind::Close => (0.08, 4.0, 5.0),
            MicKind::Overhead => (1.2, 2.0, 5.0 / 3.0),
            MicKind::Room => return 0.0,
        };
        let r = (metres.max(1e-4) / own).ln();
        (if r < 0.0 { r / near.ln() } else { r / far.ln() }).clamp(-1.0, 1.0)
    }
    /// Where it stands and points, in words ("3 cm, edge"); empty at the kit's own place.
    pub fn place_text(&self, kind: MicKind) -> String {
        let mut w = Vec::new();
        if self.distance != 0.0 {
            let m = MicMix::metres(kind, self.distance);
            w.push(match kind {
                MicKind::Close => format!("{:.0} cm", m * 100.0),
                MicKind::Overhead => format!("{m:.1} m up"),
                MicKind::Room => String::new(),
            });
        }
        if kind == MicKind::Close && self.position != 0.0 {
            w.push(if self.position < -0.6 { "middle" } else if self.position < 0.0 { "toward the middle" } else if self.position > 0.6 { "edge" } else { "toward the edge" }.to_string());
        }
        w.retain(|x| !x.is_empty());
        w.join(", ")
    }
}

/// The room around the room mics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomSize {
    /// The room the kit was recorded in, as it is.
    #[default]
    Own,
    Small,
    Medium,
    Large,
}

impl RoomSize {
    pub const ALL: [RoomSize; 4] = [RoomSize::Own, RoomSize::Small, RoomSize::Medium, RoomSize::Large];
    pub fn id(self) -> &'static str {
        ["own", "small", "medium", "large"][self as usize]
    }
    pub fn name(self) -> &'static str {
        ["Kit's own", "Small", "Medium", "Large"][self as usize]
    }
    pub fn find(s: &str) -> Option<RoomSize> {
        let k = s.trim().to_lowercase();
        RoomSize::ALL.into_iter().find(|r| r.id() == k || r.name().to_lowercase() == k).or(matches!(k.as_str(), "kit" | "none" | "off").then_some(RoomSize::Own))
    }
}

/// What a mic sounds like: a famous microphone's voice laid over the kit's recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MicModel {
    Sm57,
    Md421,
    E604,
    Beta52,
    D112,
    Re20,
    U47Fet,
    U87,
    C414,
    Km184,
    C451,
    R121,
    Coles4038,
}

/// How a microphone looks on the stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicBody {
    /// A slim dynamic (SM57).
    Dynamic,
    /// A fat dynamic or clip-on (MD 421, e604).
    BigDynamic,
    /// A kick mic: a ball or a fat can.
    Kick,
    /// A large-diaphragm condenser.
    Large,
    /// A pencil condenser.
    Pencil,
    /// A ribbon.
    Ribbon,
}

impl MicModel {
    pub const ALL: [MicModel; 13] = [
        MicModel::Sm57,
        MicModel::Md421,
        MicModel::E604,
        MicModel::Beta52,
        MicModel::D112,
        MicModel::Re20,
        MicModel::U47Fet,
        MicModel::U87,
        MicModel::C414,
        MicModel::Km184,
        MicModel::C451,
        MicModel::R121,
        MicModel::Coles4038,
    ];
    /// Its index in [`MicModel::ALL`].
    pub fn index(self) -> usize {
        MicModel::ALL.iter().position(|m| *m == self).unwrap_or(0)
    }
    /// Its id, as commands and song files spell it ("sm57").
    pub fn id(self) -> &'static str {
        self.info().0
    }
    /// Its full name.
    pub fn name(self) -> &'static str {
        self.info().1
    }
    /// A short name for a narrow label.
    pub fn short(self) -> &'static str {
        self.info().2
    }
    /// What it does to the sound, in a line.
    pub fn about(self) -> &'static str {
        self.info().3
    }
    pub fn body(self) -> MicBody {
        self.info().4
    }
    fn info(self) -> (&'static str, &'static str, &'static str, &'static str, MicBody) {
        use MicBody::*;
        match self {
            MicModel::Sm57 => ("sm57", "Shure SM57", "SM57", "Dynamic: tight lows, a bright bite at 5–6 kHz. The snare and guitar-cab classic.", Dynamic),
            MicModel::Md421 => ("md421", "Sennheiser MD 421", "MD421", "Dynamic: full lows and a clear top. Toms' favourite.", BigDynamic),
            MicModel::E604 => ("e604", "Sennheiser e604", "e604", "Clip-on dynamic: punchy, the boxy mids pulled back.", BigDynamic),
            MicModel::Beta52 => ("beta52", "Shure Beta 52A", "Beta52", "Kick: a big low thump and a sharp click at 4 kHz.", Kick),
            MicModel::D112 => ("d112", "AKG D112", "D112", "Kick: round boom, the box scooped, beater snap on top.", Kick),
            MicModel::Re20 => ("re20", "Electro-Voice RE20", "RE20", "Big dynamic: even and natural, a little dark.", Kick),
            MicModel::U47Fet => ("u47fet", "Neumann U 47 fet", "U47", "Large condenser: deep, smooth lows. Outside the kick, or in the room.", Large),
            MicModel::U87 => ("u87", "Neumann U 87", "U87", "Large condenser: open, with a soft lift around 10 kHz.", Large),
            MicModel::C414 => ("c414", "AKG C414", "C414", "Large condenser: detailed and bright. Overheads and rooms.", Large),
            MicModel::Km184 => ("km184", "Neumann KM 184", "KM184", "Pencil condenser: clean and accurate, airy top.", Pencil),
            MicModel::C451 => ("c451", "AKG C451", "C451", "Pencil condenser: crisp and bright. Hi-hats and cymbals.", Pencil),
            MicModel::R121 => ("r121", "Royer R-121", "R121", "Ribbon: warm and dark, smooth cymbals.", Ribbon),
            MicModel::Coles4038 => ("coles4038", "Coles 4038", "4038", "Ribbon: very dark and vintage. Classic overheads.", Ribbon),
        }
    }
    /// The model whose id or name is `s` ("sm57", "SM 57", "Shure SM57"…).
    pub fn find(s: &str) -> Option<MicModel> {
        let k = |x: &str| x.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
        let want = k(s);
        MicModel::ALL.into_iter().find(|m| k(m.id()) == want || k(m.name()) == want || k(m.short()) == want)
    }
}

/// The most microphones a kit's mix has (DrumGizmo's 16 outputs).
pub const KIT_MICS: usize = 16;

/// The whole kit's sound after the mics are mixed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KitBus {
    /// Saturation drive, dB on top of the kit's own (−12 clean … +6 crushed).
    pub drive: f32,
    /// The parallel smash under the kit, dB on top of the kit's own (−24…+12).
    pub smash: f32,
    /// How far back the room mics are, metres (0…12): later and roomier.
    pub room_m: f32,
    /// The overheads' width, 0 mono … 1 as recorded.
    pub width: f32,
    /// The room the room mics stand in: the kit's own, or a small, medium or large one added
    /// around them.
    pub room_size: RoomSize,
}

impl Default for KitBus {
    fn default() -> KitBus {
        KitBus { drive: 0.0, smash: 0.0, room_m: 0.0, width: 1.0, room_size: RoomSize::Own }
    }
}

impl KitBus {
    pub fn values(&self) -> [f32; 5] {
        [self.drive, self.smash, self.room_m, self.width, self.room_size as usize as f32]
    }
}

/// The musician's tweaks to a kit's mix: per drum (see [`KIT_PARTS`]), per microphone (in the
/// kit's channel order), the whole kit, and its reverb.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct KitMix {
    #[serde(default)]
    pub parts: [PartMix; 6],
    #[serde(default)]
    pub reverb: DrumReverb,
    #[serde(default)]
    pub shape: [DrumShape; 6],
    #[serde(default)]
    pub mics: [MicMix; KIT_MICS],
    #[serde(default)]
    pub bus: KitBus,
}

impl KitMix {
    pub fn is_flat(&self) -> bool {
        *self == KitMix::default()
    }
    /// The part called `name` ("kick", "Snare"…), by index.
    pub fn part_index(name: &str) -> Option<usize> {
        let n = name.trim().to_lowercase();
        KIT_PARTS.iter().position(|p| p.to_lowercase() == n || p.to_lowercase().trim_end_matches('s') == n.trim_end_matches('s'))
    }
    pub fn values(&self) -> [[f32; 4]; 6] {
        self.parts.map(|p| p.values())
    }
    /// Each mic as the mix takes it: [level dB, 1 heard / 0 silent, 1 flipped, pan −1…1 or
    /// 2 for the kit's own, model (0 the kit's own, else 1 + its index in [`MicModel::ALL`]),
    /// distance and position (−1…1 around the kit's own)]. A soloed mic silences the others.
    pub fn mic_values(&self) -> [[f32; 7]; KIT_MICS] {
        let solo = self.mics.iter().any(|m| m.solo);
        self.mics.map(|m| [m.level, if m.mute || (solo && !m.solo) { 0.0 } else { 1.0 }, if m.flip { 1.0 } else { 0.0 }, m.pan.map_or(2.0, |p| p.clamp(-1.0, 1.0)), m.model.map_or(0.0, |x| x.index() as f32 + 1.0), m.distance.clamp(-1.0, 1.0), m.position.clamp(-1.0, 1.0)])
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Instrument {
    /// A DrumGizmo kit: its drumkit XML file (the MIDI map next to it is used).
    #[serde(rename = "drumgizmo")]
    DrumGizmo { kit: PathBuf },
    /// A keyboard: which one, which of its sounds, and the controls moved away from that sound.
    Keys {
        synth: KeysSynth,
        /// The sound as the keyboard lists it (an organ registration's name, a patch's
        /// "Group/Name"); empty is the keyboard as it comes.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        sound: String,
        /// Controls by id, in the control's own units (a drawbar 0–8, a knob 0–1).
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        set: std::collections::BTreeMap<String, f32>,
    },
}

/// The keyboards a keys track can play.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeysSynth {
    /// A tonewheel organ through a rotary speaker (setBfree).
    Organ,
    /// An analogue polysynth in the OB-X family (OB-Xf).
    Obxf,
    /// A hybrid synth with a very large sound library (Surge XT).
    Surge,
    /// A 24-voice synth with ladder filters (Odin 2).
    Odin,
    /// Singing glass: stacked, beating odd-harmonic voices (the app's own).
    Vitrum,
}

impl KeysSynth {
    pub const ALL: [KeysSynth; 5] = [KeysSynth::Organ, KeysSynth::Obxf, KeysSynth::Surge, KeysSynth::Odin, KeysSynth::Vitrum];

    /// The name on screen.
    pub fn label(self) -> &'static str {
        match self {
            KeysSynth::Organ => "Organ",
            KeysSynth::Obxf => "OB-Xf",
            KeysSynth::Surge => "Surge XT",
            KeysSynth::Odin => "Odin 2",
            KeysSynth::Vitrum => "Vitrum",
        }
    }

    /// The name in commands and song files.
    pub fn id(self) -> &'static str {
        match self {
            KeysSynth::Organ => "organ",
            KeysSynth::Obxf => "obxf",
            KeysSynth::Surge => "surge",
            KeysSynth::Odin => "odin",
            KeysSynth::Vitrum => "vitrum",
        }
    }

    /// From a name as someone types it ("organ", "OB-Xf", "surge xt", "synth").
    pub fn find(name: &str) -> Option<KeysSynth> {
        let n: String = name.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
        match n.as_str() {
            "organ" | "b3" | "hammond" | "setbfree" | "tonewheel" => Some(KeysSynth::Organ),
            "obxf" | "obx" | "ob" | "oberheim" | "synth" | "analog" | "analogue" => Some(KeysSynth::Obxf),
            "surge" | "surgext" => Some(KeysSynth::Surge),
            "odin" | "odin2" => Some(KeysSynth::Odin),
            "vitrum" | "glass" => Some(KeysSynth::Vitrum),
            _ => None,
        }
    }
}

impl Instrument {
    /// What it plays, for display: the kit's folder name ("CrocellKit"), or the keyboard and
    /// its sound ("Organ · Jazz 1 all").
    pub fn label(&self) -> String {
        match self {
            Instrument::DrumGizmo { kit } => kit.parent().and_then(|p| p.file_name()).or(kit.file_stem()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "no kit".into()),
            Instrument::Keys { synth, sound, .. } if sound.is_empty() => synth.label().to_string(),
            Instrument::Keys { synth, sound, .. } => format!("{} · {}", synth.label(), sound.rsplit('/').next().unwrap_or(sound)),
        }
    }

    /// The drum kit's file, when this is a drum kit.
    pub fn kit(&self) -> Option<&PathBuf> {
        match self {
            Instrument::DrumGizmo { kit } => Some(kit),
            Instrument::Keys { .. } => None,
        }
    }

    pub fn is_keys(&self) -> bool {
        matches!(self, Instrument::Keys { .. })
    }
}

/// One MIDI note. A drum rings out when `len_s` is 0; with a length, a hand stops it that long
/// after the hit (a grabbed crash).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// Song time of the hit, seconds.
    pub t_s: f64,
    pub key: u8,
    /// 1–127.
    pub vel: u8,
    #[serde(default)]
    pub len_s: f64,
    /// A hand-placed offset from `t_s`, ms: the note is written at `t_s` and sounds this much
    /// later (or earlier). See [`feel`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub nudge_ms: f32,
}

pub(crate) fn is_zero64(v: &f64) -> bool {
    *v == 0.0
}

pub(crate) fn is_zero(v: &f32) -> bool {
    *v == 0.0
}

/// General MIDI drum names (channel 10), for showing notes.
pub fn gm_drum_name(key: u8) -> Option<&'static str> {
    Some(match key {
        35 | 36 => "Kick",
        37 => "Side stick",
        38 | 40 => "Snare",
        39 => "Clap",
        41 | 43 => "Floor tom",
        42 => "Hi-hat closed",
        44 => "Hi-hat pedal",
        45 | 47 => "Low tom",
        46 => "Hi-hat open",
        48 | 50 => "High tom",
        49 | 57 => "Crash",
        51 | 59 => "Ride",
        52 => "China",
        53 => "Ride bell",
        55 => "Splash",
        _ => return None,
    })
}

/// A folder of tracks that sit side by side, with its own mute, solo, level and pan on top of
/// theirs (a group bus).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: u32,
    pub name: String,
    /// Added to each member's level.
    #[serde(default)]
    pub gain_db: f32,
    /// A balance on the members' mix: −1 left … +1 right.
    #[serde(default)]
    pub pan: f32,
    #[serde(default)]
    pub mute: bool,
    #[serde(default)]
    pub solo: bool,
    /// Shown as one column in the lanes.
    #[serde(default)]
    pub folded: bool,
    /// The group's stack: each audio track in it runs through this first, then its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<Stack>,
    /// Read from older songs only ("one sound" kept as copies on each track): made into
    /// [`Group::stack`] on load.
    #[serde(default, skip_serializing, rename = "shared")]
    pub was_shared: bool,
}

impl Track {
    /// How take `id` measured up, if it was graded.
    pub fn grade(&self, id: u32) -> Option<&Grade> {
        self.grades.iter().find(|g| g.take == id)
    }
    /// A voice: its takes are graded on pitch as well as timing.
    pub fn is_voice(&self) -> bool {
        matches!(self.role, Role::LeadVocal | Role::BackingVocal)
    }
    /// The marks of the takes that play, each with the take's number, where they fall in
    /// the song now (a clip can have moved its take), in time order. Dismissed ones too.
    pub fn marks(&self) -> Vec<(u32, Mark)> {
        let mut out = Vec::new();
        for c in self.clips().iter().filter(|c| !c.mute) {
            let Some(k) = c.take.and_then(|id| self.take(id)) else { continue };
            let Some(g) = self.grade(k.id) else { continue };
            // A time in the song when the take was graded, to where the clip plays it now.
            let shift = c.start_s - (k.start_s + c.src_s);
            for m in &g.marks {
                let (a, b) = (m.t_s + shift, m.end_s + shift);
                if b > c.start_s && a < c.end_s() {
                    out.push((k.number, Mark { t_s: a.max(c.start_s), end_s: b.min(c.end_s()), ..m.clone() }));
                }
            }
        }
        out.sort_by(|a, b| a.1.t_s.total_cmp(&b.1.t_s));
        out
    }
    pub fn is_midi(&self) -> bool {
        self.midi.is_some()
    }
    /// A track that can have a guitar tone: recorded here, and not a MIDI track.
    pub fn takes_a_tone(&self) -> bool {
        self.source == Source::Recorded && self.midi.is_none() && self.line_in.is_none()
    }
    /// A MIDI track that plays a drum kit.
    pub fn is_drums(&self) -> bool {
        self.midi.as_ref().is_some_and(|m| !m.instrument.is_keys())
    }
    /// A MIDI track that plays a keyboard.
    pub fn is_keys(&self) -> bool {
        self.midi.as_ref().is_some_and(|m| m.instrument.is_keys())
    }
    pub fn notes(&self) -> &[Note] {
        self.midi.as_ref().map_or(&[], |m| &m.notes)
    }
    pub fn clips(&self) -> &[Clip] {
        self.clips.as_deref().unwrap_or(&[])
    }
    pub fn take(&self, id: u32) -> Option<&Take> {
        self.takes.iter().find(|t| t.id == id)
    }
    /// The takes of one recording run (every pass of a loop), oldest first.
    pub fn group(&self, group: u32) -> impl Iterator<Item = &Take> {
        self.takes.iter().filter(move |t| t.group == group)
    }
    /// The take that plays at song time `t`, if a take clip is there.
    pub fn take_at(&self, t: f64) -> Option<u32> {
        self.clips().iter().find(|c| c.contains(t)).and_then(|c| c.take)
    }
    /// The takes that are heard (some clip plays from them).
    pub fn picked(&self, take: u32) -> bool {
        self.clips().iter().any(|c| c.take == Some(take) && !c.mute)
    }
}

/// One recorded pass. `file` holds what was heard (the tone); `di` the clean guitar, for
/// re-amping. Both start at `start_s` in the song.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Take {
    pub id: u32,
    /// 1, 2, 3… on this track, as shown on the strip tags.
    pub number: u32,
    /// Takes recorded in one run (every pass over a loop) share a group.
    pub group: u32,
    pub file: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub di: Option<PathBuf>,
    pub start_s: f64,
    pub len_s: f64,
    /// How much of its start is a lead-in nobody played in (the click before the pass): the
    /// take's clip starts after it, so the bars before a punch-in stay as they were. The
    /// clip's top edge can still be dragged up over it.
    #[serde(default, skip_serializing_if = "is_zero64")]
    pub lead_s: f64,
    /// The tone it was recorded with.
    #[serde(default)]
    pub tone: String,
    /// What `file` sounds like, as a key of the tone settings and level it was recorded
    /// through ([`Take::level_db`]). While the track's tone still has this key, `file` is
    /// played; once it differs, the clean guitar (`di`) is played through the track's tone
    /// instead. `None`: recorded before tracks had tones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone_key: Option<String>,
    /// The listening level it was recorded at, dB: a take is as loud as it was heard, and
    /// stays so when its tone changes. `None` until it is first needed (an older take).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_db: Option<f32>,
    /// Loudest sample, dBFS.
    #[serde(default)]
    pub peak_db: f32,
}

impl Take {
    pub fn end_s(&self) -> f64 {
        self.start_s + self.len_s
    }
}

/// A piece of a track's file placed on the song timeline. All times are seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    /// Where the clip starts in the song.
    pub start_s: f64,
    /// Where in the file the clip's audio starts.
    pub src_s: f64,
    pub len_s: f64,
    #[serde(default)]
    pub fade_in_s: f64,
    #[serde(default)]
    pub fade_out_s: f64,
    #[serde(default)]
    pub gain_db: f32,
    /// A muted clip stays on the lane (dimmed) but is silent.
    #[serde(default)]
    pub mute: bool,
    /// Plays from this take instead of the track's file (`src_s` is then a time in the take).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub take: Option<u32>,
}

impl Clip {
    /// The whole file from the top of the song.
    pub fn whole(len_s: f64) -> Clip {
        Clip { start_s: 0.0, src_s: 0.0, len_s, fade_in_s: 0.0, fade_out_s: 0.0, gain_db: 0.0, mute: false, take: None }
    }
    /// All of a take, where it was recorded.
    pub fn of_take(t: &Take) -> Clip {
        let lead = t.lead_s.clamp(0.0, t.len_s);
        Clip { start_s: t.start_s + lead, src_s: lead, len_s: t.len_s - lead, take: Some(t.id), ..Clip::whole(0.0) }
    }
    pub fn end_s(&self) -> f64 {
        self.start_s + self.len_s
    }
    pub fn contains(&self, t: f64) -> bool {
        t >= self.start_s && t < self.end_s()
    }
    /// Keeps the fades inside the clip (they may meet but not cross).
    fn fit_fades(&mut self) {
        self.fade_in_s = self.fade_in_s.clamp(0.0, self.len_s);
        self.fade_out_s = self.fade_out_s.clamp(0.0, self.len_s - self.fade_in_s);
    }
}

/// Edits on a track's clip list. Each keeps the list sorted and free of overlaps, and returns
/// how many clips it changed (0 means nothing was there to edit).
pub mod tone;
pub mod kit_changes;
pub use kit_changes::{KitChange, KitSetup, mic_title};
pub mod kit_profile;
pub use kit_profile::KitProfile;
pub mod keys_preset;
pub use keys_preset::KeysPreset;
pub mod feel;
pub mod eq;
pub mod tape;
pub mod harmony;
pub mod strip;
pub mod stack;
pub use stack::{Stack, StackPreset};
pub use strip::{RIDE_MAX_DB, RIDE_OFF_DB, Reverb, Ride, SEND_RIDE_MAX_DB, Strip};
pub mod folders;
pub mod headphones;
pub use headphones::{Headphone, Headphones};
pub use eq::{BandKind, Compressor, Eq, EqBand, Limiter, Master};
pub use tape::{TAPE_SPEEDS, Tape};
pub use feel::{FEEL_DRUMS, FEEL_PRESETS, Feel, Grid, SwingOn};
pub mod pattern;
pub use pattern::{Pattern, PatternNote};
pub mod tab;
pub mod grade;
pub use grade::{Dismissal, Grade, Mark, MarkKind};
pub use tab::{Tab, TabChord, TabNote, TabPart};

pub mod clip_edit {
    use super::Clip;

    /// Edits shorter than this (1 ms) are treated as "at the edge" and skipped.
    pub const EPS: f64 = 0.001;

    /// Splits whichever clip spans `t`. Returns 1 if a clip was split.
    pub fn split(clips: &mut Vec<Clip>, t: f64) -> usize {
        let Some(i) = clips.iter().position(|c| t > c.start_s + EPS && t < c.end_s() - EPS) else { return 0 };
        let c = clips[i].clone();
        let cut = t - c.start_s;
        let mut left = c.clone();
        left.len_s = cut;
        left.fade_out_s = 0.0;
        left.fit_fades();
        let mut right = c;
        right.start_s = t;
        right.src_s += cut;
        right.len_s -= cut;
        right.fade_in_s = 0.0;
        right.fit_fades();
        clips[i] = left;
        clips.insert(i + 1, right);
        1
    }

    /// Removes the audio between `a` and `b`, splitting clips at both edges. Returns the number
    /// of clips removed or shortened.
    pub fn cut(clips: &mut Vec<Clip>, a: f64, b: f64) -> usize {
        split(clips, a);
        split(clips, b);
        let before = clips.len();
        clips.retain(|c| !(c.start_s >= a - EPS && c.end_s() <= b + EPS));
        before - clips.len()
    }

    /// Puts `c` on the lane, replacing whatever played in its time.
    pub fn place(clips: &mut Vec<Clip>, c: Clip) {
        cut(clips, c.start_s, c.end_s());
        clips.retain(|x| !(x.start_s >= c.start_s - EPS && x.end_s() <= c.end_s() + EPS));
        let at = clips.iter().position(|x| x.start_s > c.start_s).unwrap_or(clips.len());
        clips.insert(at, c);
    }

    /// Takes the time `a..b` out of the song: the audio there goes, and everything after it
    /// moves up by `b − a` (a ripple delete).
    pub fn remove_time(clips: &mut Vec<Clip>, a: f64, b: f64) {
        cut(clips, a, b);
        let d = b - a;
        for c in clips.iter_mut().filter(|c| c.start_s >= b - EPS) {
            c.start_s -= d;
        }
    }

    /// Mutes (or unmutes) the audio between `a` and `b`, splitting clips at both edges.
    pub fn mute(clips: &mut Vec<Clip>, a: f64, b: f64, on: bool) -> usize {
        split(clips, a);
        split(clips, b);
        let mut n = 0;
        for c in clips.iter_mut().filter(|c| c.start_s >= a - EPS && c.end_s() <= b + EPS) {
            c.mute = on;
            n += 1;
        }
        n
    }

    /// The clip that holds `t`, or failing that the nearest one within `slack` seconds.
    pub fn at(clips: &[Clip], t: f64, slack: f64) -> Option<usize> {
        clips.iter().position(|c| c.contains(t)).or_else(|| {
            clips
                .iter()
                .enumerate()
                .map(|(i, c)| (i, if t < c.start_s { c.start_s - t } else { t - c.end_s() }))
                .filter(|(_, d)| *d <= slack)
                .min_by(|x, y| x.1.total_cmp(&y.1))
                .map(|(i, _)| i)
        })
    }

    /// Moves clip `i`'s edges. The clip can't grow past the ends of its file (`file_len_s`) or
    /// into its neighbours; the result is clamped to that. Returns the new (start, end).
    pub fn trim(clips: &mut [Clip], i: usize, start: Option<f64>, end: Option<f64>, file_len_s: f64) -> (f64, f64) {
        let lo = (clips[i].start_s - clips[i].src_s).max(if i > 0 { clips[i - 1].end_s() } else { f64::MIN }).max(0.0);
        let src_end = clips[i].src_s + clips[i].len_s;
        let hi_file = clips[i].end_s() + (file_len_s - src_end).max(0.0);
        let hi = hi_file.min(clips.get(i + 1).map(|n| n.start_s).unwrap_or(f64::MAX));
        let c = &mut clips[i];
        let mut s = start.unwrap_or(c.start_s).clamp(lo, hi);
        let mut e = end.unwrap_or(c.end_s()).clamp(lo, hi);
        if e - s < EPS * 10.0 {
            // Too short to keep: leave the clip as it was.
            s = c.start_s;
            e = c.end_s();
        }
        c.src_s += s - c.start_s;
        c.start_s = s;
        c.len_s = e - s;
        c.fit_fades();
        (s, e)
    }

    /// The one clip that spans `a..b` once it has been split at both: fades need a single clip.
    fn single_between(clips: &[Clip], a: f64, b: f64) -> Result<usize, String> {
        let inside: Vec<usize> = (0..clips.len()).filter(|&i| clips[i].start_s < b - EPS && clips[i].end_s() > a + EPS).collect();
        match inside.as_slice() {
            [] => Err("nothing plays there to fade".into()),
            [i] if clips[*i].start_s <= a + EPS && clips[*i].end_s() >= b - EPS => Ok(*i),
            _ => Err("the fade crosses a gap or a clip edge; fade each clip on its own".into()),
        }
    }

    /// Fades out from full level at `a` to silence at `b`, then removes the audio from `b` to
    /// `silent_to` (default: the end of the clip that plays at `a`; the engine passes the section end).
    pub fn fade_out(clips: &mut Vec<Clip>, a: f64, b: f64, silent_to: Option<f64>) -> Result<(), String> {
        let i = at(clips, a, 0.0).ok_or("nothing plays where the fade starts")?;
        let to = silent_to.unwrap_or(clips[i].end_s()).max(b);
        split(clips, a);
        cut(clips, b, to);
        split(clips, b);
        let i = single_between(clips, a, b)?;
        clips[i].fade_out_s = 0.0;
        set_fades(&mut clips[i], None, Some(b - a));
        Ok(())
    }

    /// Fades in from silence at `a` to full level at `b`, after removing the audio from
    /// `silent_from` (default: the start of the clip that plays at `b`) to `a`.
    pub fn fade_in(clips: &mut Vec<Clip>, a: f64, b: f64, silent_from: Option<f64>) -> Result<(), String> {
        let i = at(clips, b - EPS * 2.0, 0.0).ok_or("nothing plays where the fade ends")?;
        let from = silent_from.unwrap_or(clips[i].start_s).min(a);
        split(clips, b);
        cut(clips, from, a);
        split(clips, a);
        let i = single_between(clips, a, b)?;
        clips[i].fade_in_s = 0.0;
        set_fades(&mut clips[i], Some(b - a), None);
        Ok(())
    }

    pub fn set_fades(c: &mut Clip, fade_in_s: Option<f64>, fade_out_s: Option<f64>) {
        if let Some(v) = fade_in_s {
            c.fade_in_s = v.max(0.0);
        }
        if let Some(v) = fade_out_s {
            c.fade_out_s = v.max(0.0);
        }
        // Keep the one just set when both no longer fit.
        if fade_in_s.is_some() && fade_out_s.is_none() {
            c.fade_in_s = c.fade_in_s.min(c.len_s);
            c.fade_out_s = c.fade_out_s.min(c.len_s - c.fade_in_s);
        } else {
            c.fade_out_s = c.fade_out_s.min(c.len_s);
            c.fade_in_s = c.fade_in_s.min(c.len_s - c.fade_out_s);
        }
    }
}

/// A named stretch of the song, `start_bar..end_bar` (end exclusive). Positions are 1-based
/// bars and may be fractional, so a border can sit on a beat: in 4/4, 16.75 is beat 4 of bar 16.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub name: String,
    pub start_bar: f64,
    pub end_bar: f64,
    /// Short description shown under the name ("lead vocal enters").
    #[serde(default)]
    pub note: String,
}

impl Section {
    /// "bars 17–32" when it runs from bar line to bar line, else where it starts and ends:
    /// "bar 16 beat 4 → bar 33" (up to the bar 33 line).
    pub fn span(&self, beats_per_bar: u32) -> String {
        if self.start_bar < 1.0 - 1e-6 {
            // Before bar 1 there are no bar numbers worth reading.
            return format!("lead-in → {}", fmt_position(self.end_bar, beats_per_bar));
        }
        if is_whole(self.start_bar) && is_whole(self.end_bar) {
            format!("bars {}–{}", self.start_bar.round() as i64, self.end_bar.round() as i64 - 1)
        } else {
            format!("{} → {}", fmt_position(self.start_bar, beats_per_bar), fmt_position(self.end_bar, beats_per_bar))
        }
    }
    /// Length in bars.
    pub fn bars(&self) -> f64 {
        self.end_bar - self.start_bar
    }
}

/// Two bar positions are the same line (sections sharing a border).
pub fn same_line(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn is_whole(b: f64) -> bool {
    (b - b.round()).abs() < 1e-6
}

/// A bar position as the musician says it: "bar 17" (on the bar line), "bar 16 beat 4",
/// "bar 16 beat 4½" (the off-beat eighth), "bar 16 beat 4¼". Finer positions show the nearest
/// sixteenth. Words, not "16.4", so nobody mistakes it for a decimal bar.
pub fn fmt_position(bar: f64, beats_per_bar: u32) -> String {
    let bpb = beats_per_bar.max(1) as i64;
    let six = ((bar - 1.0) * (bpb * 4) as f64).round() as i64;
    let b = six.div_euclid(bpb * 4) + 1;
    let rest = six.rem_euclid(bpb * 4);
    let frac = ["", "¼", "½", "¾"][(rest % 4) as usize];
    if rest == 0 { format!("bar {b}") } else { format!("bar {b} beat {}{frac}", rest / 4 + 1) }
}

/// What dragged or split positions snap to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Snap {
    Bar,
    #[default]
    Beat,
    Eighth,
    Sixteenth,
    Off,
}

impl Snap {
    pub const ALL: [Snap; 5] = [Snap::Bar, Snap::Beat, Snap::Eighth, Snap::Sixteenth, Snap::Off];

    pub fn label(self) -> &'static str {
        match self {
            Snap::Bar => "Bar",
            Snap::Beat => "Beat",
            Snap::Eighth => "1/8",
            Snap::Sixteenth => "1/16",
            Snap::Off => "Off",
        }
    }

    /// The grid step in bars (`None`: no grid).
    pub fn step(self, beats_per_bar: u32) -> Option<f64> {
        let beat = 1.0 / beats_per_bar.max(1) as f64;
        match self {
            Snap::Bar => Some(1.0),
            Snap::Beat => Some(beat),
            Snap::Eighth => Some(beat / 2.0),
            Snap::Sixteenth => Some(beat / 4.0),
            Snap::Off => None,
        }
    }

    /// `bar` moved to the nearest grid line.
    pub fn apply(self, bar: f64, beats_per_bar: u32) -> f64 {
        match self.step(beats_per_bar) {
            Some(st) => {
                let k = ((bar - 1.0) / st).round();
                // Keep whole and beat positions exact (no 16.999999).
                ((1.0 + k * st) * 1e9).round() / 1e9
            }
            None => bar,
        }
    }
}

/// Where section `i`'s start (`start == true`) or end edge can move to, as `(lowest, highest)`
/// bar positions, and the neighbour that shares that border (it moves with it). Every section
/// keeps at least `min_len` bars; an edge without a neighbour can't cross into another section or
/// past `last_bar_line` (the bar line after the song's last bar), or before `first_line` (the
/// song's first sample as a bar position: the lead-in before bar 1 can hold a section too).
pub fn section_edge_range(sections: &[Section], i: usize, start: bool, first_line: f64, last_bar_line: f64, min_len: f64) -> (f64, f64, Option<usize>) {
    let sec = &sections[i];
    if start {
        let prev = i.checked_sub(1);
        match prev {
            Some(p) if same_line(sections[p].end_bar, sec.start_bar) => (sections[p].start_bar + min_len, sec.end_bar - min_len, Some(p)),
            Some(p) => (sections[p].end_bar, sec.end_bar - min_len, None),
            None => (first_line.min(sec.start_bar), sec.end_bar - min_len, None),
        }
    } else {
        match sections.get(i + 1) {
            Some(n) if same_line(n.start_bar, sec.end_bar) => (sec.start_bar + min_len, n.end_bar - min_len, Some(i + 1)),
            Some(n) => (sec.start_bar + min_len, n.start_bar, None),
            None => (sec.start_bar + min_len, last_bar_line.max(sec.end_bar), None),
        }
    }
}

/// How the song keeps its stems on the grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    /// One BPM and a bar-1 offset.
    #[default]
    FixedTempo,
    /// A tempo map that follows the audio (not built yet).
    TempoMap,
    /// Time-stretch the stems onto the grid (not built yet).
    WarpAudio,
}

/// The result of checking the stems against the grid (from the drum stem).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncReport {
    /// Stem the report was measured on.
    pub analysed_track: u32,
    /// Drum hits found.
    pub hits: usize,
    /// Share of hits within 30 ms of the eighth-note grid, 0..1.
    pub on_grid: f32,
    /// Linear drift of the hits against the grid, ms per minute.
    pub drift_ms_per_min: f32,
    /// Tempo that would remove the linear drift.
    pub measured_bpm: f64,
    /// Median offset of hits from the grid in consecutive 20 s windows, ms.
    pub windows_ms: Vec<f32>,
    /// True when a fixed tempo is good enough (on_grid ≥ 90% and |drift| ≤ 2 ms/min).
    pub on_the_grid: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Song {
    pub name: String,
    pub album: String,
    pub sample_rate: u32,
    /// Length of the longest stem, seconds.
    pub length_s: f64,
    pub bpm: f64,
    pub beats_per_bar: u32,
    /// Where bar 1 beat 1 falls in the audio, seconds.
    pub bar1_offset_s: f64,
    #[serde(default)]
    pub sync_mode: SyncMode,
    #[serde(default)]
    pub sync: Option<SyncReport>,
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub sections: Vec<Section>,
    /// The zip the stems came from (for the Import card).
    #[serde(default)]
    pub imported_from: Option<PathBuf>,
    #[serde(default)]
    pub click: Click,
    /// Observations from the last analysis (the "Aquafire Studio noticed" card).
    #[serde(default)]
    pub notes: Vec<String>,
    /// Master level in dB. Imported stems sum to a mastered mix that peaks above 0 dBFS
    /// (one song measured +2.7 dB), so the master starts with 6 dB of headroom.
    #[serde(default = "default_master_db")]
    pub master_db: f32,
    /// The master section: the mix's own EQ and limiter.
    #[serde(default, skip_serializing_if = "eq::Master::is_unset")]
    pub master: eq::Master,
    /// Practice settings (they apply only in Practice mode).
    #[serde(default)]
    pub practice: Practice,
    /// Track groups, in the order their tracks appear.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    /// Stretches played at another tempo than the song's, in time order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tempo_sections: Vec<TempoSection>,
    /// The reverb every track can send to.
    #[serde(default, skip_serializing_if = "Reverb::is_unset")]
    pub reverb: Reverb,
}

/// A stretch of the song played at its own tempo (a free intro, a slower bridge). The click and
/// the ruler follow it there: its first beat is at `from_s` and it counts in the song's metre.
/// Bar numbers, sections and loops stay on the song's own grid.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TempoSection {
    pub from_s: f64,
    pub to_s: f64,
    pub bpm: f64,
}

impl TempoSection {
    pub fn beat_s(&self) -> f64 {
        60.0 / self.bpm
    }
    pub fn holds(&self, s: f64) -> bool {
        s >= self.from_s && s < self.to_s
    }
    /// The times of its beats, each with its number from 0.
    pub fn beats(&self) -> impl Iterator<Item = (u32, f64)> + '_ {
        (0u32..).map(|k| (k, self.from_s + k as f64 * self.beat_s())).take_while(|(_, t)| *t < self.to_s - 1e-6)
    }
}

/// The most tempo sections a song can have.
pub const MAX_TEMPO_SECTIONS: usize = 8;

fn default_master_db() -> f32 {
    -6.0
}

/// How Practice mode plays the song. Remembered per song; not undoable (they are settings,
/// not edits).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Practice {
    /// Bars of click before playback starts (0 = none).
    pub count_in_bars: u32,
    /// Count in again before every pass of the loop, not only the first.
    pub count_in_each_pass: bool,
    /// Beats of click between passes of a loop, to get ready for the next one (0 = none).
    /// A count-in before every pass takes its place.
    pub loop_gap_beats: f64,
    /// The track you are learning or replacing.
    pub part: Option<u32>,
    /// Its level while practising, in dB relative to its mix level ([`PART_OFF_DB`] or lower =
    /// silent).
    pub part_db: f32,
    /// Playback speed, 0.5..=1.0; the pitch stays.
    pub speed: f64,
}

/// At or below this the practice part is silent.
pub const PART_OFF_DB: f32 = -60.0;
pub const SPEED_MIN: f64 = 0.5;

impl Default for Practice {
    fn default() -> Self {
        Practice { count_in_bars: 1, count_in_each_pass: true, loop_gap_beats: 0.0, part: None, part_db: PART_OFF_DB, speed: 1.0 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Click {
    pub enabled: bool,
    pub gain_db: f32,
}

impl Default for Click {
    fn default() -> Self {
        Click { enabled: true, gain_db: -6.0 }
    }
}

impl Song {
    pub fn beat_s(&self) -> f64 {
        60.0 / self.bpm
    }
    pub fn bar_s(&self) -> f64 {
        self.beat_s() * self.beats_per_bar as f64
    }
    /// The tempo section a time falls in, if any.
    pub fn tempo_section_at(&self, s: f64) -> Option<&TempoSection> {
        self.tempo_sections.iter().find(|r| r.holds(s))
    }
    /// The tempo the click keeps at a time.
    pub fn bpm_at(&self, s: f64) -> f64 {
        self.tempo_section_at(s).map_or(self.bpm, |r| r.bpm)
    }
    /// Gives `from_s..to_s` its own tempo. It takes the place of whatever tempo sections it
    /// overlaps.
    pub fn set_tempo_section(&mut self, from_s: f64, to_s: f64, bpm: f64) -> Result<(), String> {
        let (a, b) = (from_s.max(0.0), to_s.min(self.length_s));
        if !(30.0..=300.0).contains(&bpm) {
            return Err(format!("tempo {bpm} is outside 30–300 BPM"));
        }
        if b - a < 60.0 / bpm {
            return Err("a tempo section needs room for at least one beat".into());
        }
        self.clear_tempo(a, b);
        if self.tempo_sections.len() >= MAX_TEMPO_SECTIONS {
            return Err(format!("a song can have at most {MAX_TEMPO_SECTIONS} tempo sections"));
        }
        self.tempo_sections.push(TempoSection { from_s: a, to_s: b, bpm });
        self.tempo_sections.sort_by(|x, y| x.from_s.total_cmp(&y.from_s));
        Ok(())
    }
    /// Puts `a..b` back on the song's tempo: tempo sections there go, and one that reaches in
    /// from outside is cut back (its beats stay where they were). Returns how many changed.
    pub fn clear_tempo(&mut self, a: f64, b: f64) -> usize {
        let mut out = Vec::new();
        let mut changed = 0;
        for r in self.tempo_sections.drain(..) {
            if r.to_s <= a + 1e-9 || r.from_s >= b - 1e-9 {
                out.push(r);
                continue;
            }
            changed += 1;
            if r.from_s < a - 1e-9 {
                out.push(TempoSection { to_s: a, ..r });
            }
            if r.to_s > b + 1e-9 {
                // Keep its beats in place: start the rest on its next beat.
                let k = ((b - r.from_s) / r.beat_s() - 1e-9).ceil();
                let from = r.from_s + k * r.beat_s();
                if r.to_s - from > 1e-6 {
                    out.push(TempoSection { from_s: from, ..r });
                }
            }
        }
        self.tempo_sections = out;
        changed
    }
    /// Moves the tempo sections with an edit of the song's time: `f` maps an old time to its
    /// new one. A section left with no length goes.
    fn move_tempo(&mut self, f: impl Fn(f64) -> f64) {
        for r in &mut self.tempo_sections {
            (r.from_s, r.to_s) = (f(r.from_s), f(r.to_s));
        }
        self.tempo_sections.retain(|r| r.to_s - r.from_s > 1e-6);
    }
    /// Makes the song `len_s` longer at `at_s`: on every track the audio, drum notes, tab and
    /// takes from there on move later, and the song's sections stretch or move with them (a
    /// section that starts exactly at `at_s` grows to take in the new room). With `copy_from_s`
    /// the new room is filled with a copy of what plays (audio and drum notes) from that time
    /// on, as it was before the edit; without it the room is empty. Room put in before bar 1
    /// makes the lead-in longer rather than moving the bar lines against the music: bar 1 is
    /// still the same music after it.
    pub fn insert_time(&mut self, at_s: f64, len_s: f64, copy_from_s: Option<f64>) {
        use clip_edit::EPS;
        let (at_bar, bars) = (self.s_to_bar(at_s), len_s / self.bar_s());
        let lead_in = at_s < self.bar1_offset_s - EPS;
        let later = |t: f64| if t >= at_s - EPS { t + len_s } else { t };
        for t in &mut self.tracks {
            if let Some(clips) = &mut t.clips {
                let before = clips.clone();
                clip_edit::split(clips, at_s);
                for c in clips.iter_mut() {
                    c.start_s = later(c.start_s);
                }
                if let Some(from) = copy_from_s {
                    let at = clips.iter().position(|c| c.start_s >= at_s - EPS).unwrap_or(clips.len());
                    let mut copies = Vec::new();
                    for c in before.iter().filter(|c| c.start_s < from + len_s - EPS && c.end_s() > from + EPS) {
                        let (a, b) = (c.start_s.max(from), c.end_s().min(from + len_s));
                        let mut n = c.clone();
                        n.src_s += a - c.start_s;
                        n.start_s = at_s + (a - from);
                        n.len_s = b - a;
                        // A fade belongs to the edge it was set on.
                        if a > c.start_s + EPS {
                            n.fade_in_s = 0.0;
                        }
                        if b < c.end_s() - EPS {
                            n.fade_out_s = 0.0;
                        }
                        n.fit_fades();
                        copies.push(n);
                    }
                    clips.splice(at..at, copies);
                }
            }
            for k in &mut t.takes {
                k.start_s = later(k.start_s);
            }
            t.strip.insert_time(at_s, len_s);
            if let Some(n) = &mut t.tune {
                n.insert_time(at_s, len_s);
            }
            if let Some(m) = &mut t.midi {
                let copies: Vec<Note> = copy_from_s.map_or(vec![], |from| m.notes.iter().filter(|n| n.t_s >= from - EPS && n.t_s < from + len_s - EPS).map(|n| Note { t_s: at_s + (n.t_s - from), ..n.clone() }).collect());
                for n in &mut m.notes {
                    n.t_s = later(n.t_s);
                }
                m.notes.extend(copies);
                m.notes.sort_by(|a, b| a.t_s.total_cmp(&b.t_s));
            }
            if let Some(tab) = &mut t.tab {
                let later_bar = |b: &mut f64| {
                    if lead_in && *b < at_bar - 1e-6 {
                        *b -= bars;
                    } else if !lead_in && *b >= at_bar - 1e-6 {
                        *b += bars;
                    }
                };
                tab.chords.iter_mut().for_each(|c| later_bar(&mut c.bar));
                tab.parts.iter_mut().flat_map(|p| p.notes.iter_mut()).for_each(|n| later_bar(&mut n.bar));
            }
        }
        for s in &mut self.sections {
            // In the lead-in the bar lines move with the music, so it is what comes before
            // the new room that gets other bar numbers.
            for b in [&mut s.start_bar, &mut s.end_bar] {
                if lead_in && *b <= at_bar + 1e-6 {
                    *b -= bars;
                } else if !lead_in && *b > at_bar + 1e-6 {
                    *b += bars;
                }
            }
        }
        self.move_tempo(|t| if t > at_s + EPS { t + len_s } else { t });
        if lead_in {
            self.bar1_offset_s += len_s;
        }
        self.length_s += len_s;
    }
    /// Time of the start of `bar` (1-based; fractional bars allowed).
    pub fn bar_to_s(&self, bar: f64) -> f64 {
        self.bar1_offset_s + (bar - 1.0) * self.bar_s()
    }
    /// Slips everything that sounds from `at_s` on by `d` seconds (later when positive) on every
    /// track, leaving the bar lines, sections and tab where they are: for a recording that
    /// jumps against its own tempo part-way through. Moving later opens a gap of `d`; the audio
    /// before it plays on through the gap (a repeat of what follows, so pick a quiet moment
    /// just before a hit), with 5 ms fades each side of the join. Moving earlier drops the
    /// audio in `at_s..at_s − d`.
    pub fn slip(&mut self, at_s: f64, d: f64) {
        use clip_edit::EPS;
        const FADE: f64 = 0.005;
        for t in &mut self.tracks {
            if let Some(clips) = &mut t.clips {
                if d > 0.0 {
                    clip_edit::split(clips, at_s);
                    for c in clips.iter_mut() {
                        if c.start_s >= at_s - EPS {
                            if (c.start_s - at_s).abs() <= EPS {
                                c.fade_in_s = c.fade_in_s.max(FADE);
                            }
                            c.start_s += d;
                        } else if (c.end_s() - at_s).abs() <= EPS {
                            c.len_s += d;
                            c.fade_out_s = c.fade_out_s.max(FADE);
                        }
                        c.fit_fades();
                    }
                } else {
                    clip_edit::remove_time(clips, at_s, at_s - d);
                    for c in clips.iter_mut() {
                        if (c.start_s - at_s).abs() <= EPS {
                            c.fade_in_s = c.fade_in_s.max(FADE);
                        } else if (c.end_s() - at_s).abs() <= EPS {
                            c.fade_out_s = c.fade_out_s.max(FADE);
                        }
                        c.fit_fades();
                    }
                }
            }
            for k in &mut t.takes {
                if k.start_s >= at_s - EPS {
                    k.start_s = (k.start_s + d).max(at_s);
                }
            }
            if let Some(m) = &mut t.midi {
                if d < 0.0 {
                    m.notes.retain(|n| !(n.t_s >= at_s - EPS && n.t_s < at_s - d - EPS));
                }
                m.notes.iter_mut().filter(|n| n.t_s >= at_s - EPS).for_each(|n| n.t_s += d);
            }
            if d < 0.0 {
                t.strip.remove_time(at_s, at_s - d);
            } else {
                t.strip.insert_time(at_s, d);
            }
            if let Some(n) = &mut t.tune {
                if d < 0.0 { n.remove_time(at_s, at_s - d) } else { n.insert_time(at_s, d) }
            }
        }
        self.move_tempo(|t| if t >= at_s - EPS { (t + d).max(at_s) } else { t });
        self.length_s += d;
    }
    /// Takes the time `a..b` out of the whole song, the opposite of [`Song::insert_time`]: on
    /// every track the audio and drum notes there go and everything after moves up; sections
    /// shrink or move with the music, and time taken from before bar 1 shortens the lead-in
    /// rather than moving the bar lines against the music. Audio that now opens the song
    /// part-way through a sound gets a few ms of fade so it doesn't click, and so do the two
    /// sides of a join in mid-song.
    pub fn remove_time(&mut self, a: f64, b: f64) {
        use clip_edit::EPS;
        let d = b - a;
        let old = (self.bar1_offset_s,);
        self.bar1_offset_s -= (b.min(old.0) - a).max(0.0);
        let up = |t: f64| if t >= b - EPS { t - d } else { t.min(a) };
        let (off, bar_s) = (self.bar1_offset_s, self.bar_s());
        let bar = |x: f64| (up(old.0 + (x - 1.0) * bar_s) - off) / bar_s + 1.0;
        for t in &mut self.tracks {
            if let Some(clips) = &mut t.clips {
                clip_edit::remove_time(clips, a, b);
                if a <= EPS {
                    for c in clips.iter_mut().filter(|c| c.start_s <= EPS && c.src_s > EPS) {
                        c.fade_in_s = c.fade_in_s.max(0.005);
                        c.fit_fades();
                    }
                } else {
                    // A join in mid-song: a few ms of fade each side, or held notes click.
                    for c in clips.iter_mut() {
                        if (c.start_s + c.len_s - a).abs() <= EPS {
                            c.fade_out_s = c.fade_out_s.max(0.005);
                            c.fit_fades();
                        } else if (c.start_s - a).abs() <= EPS {
                            c.fade_in_s = c.fade_in_s.max(0.005);
                            c.fit_fades();
                        }
                    }
                }
            }
            for k in &mut t.takes {
                k.start_s = up(k.start_s);
            }
            t.strip.remove_time(a, b);
            if let Some(n) = &mut t.tune {
                n.remove_time(a, b);
            }
            if let Some(m) = &mut t.midi {
                m.notes.retain(|n| !(n.t_s >= a - EPS && n.t_s < b - EPS));
                m.notes.iter_mut().for_each(|n| n.t_s = up(n.t_s));
            }
            if let Some(tab) = &mut t.tab {
                let gone = |x: f64| { let t = old.0 + (x - 1.0) * bar_s; t >= a - EPS && t < b - EPS };
                tab.chords.retain(|c| !gone(c.bar));
                tab.chords.iter_mut().for_each(|c| c.bar = bar(c.bar));
                for p in &mut tab.parts {
                    p.notes.retain(|n| !gone(n.bar));
                    p.notes.iter_mut().for_each(|n| n.bar = bar(n.bar));
                }
            }
        }
        for s in &mut self.sections {
            (s.start_bar, s.end_bar) = (bar(s.start_bar), bar(s.end_bar));
        }
        self.sections.retain(|s| s.end_bar - s.start_bar > 1e-6);
        self.move_tempo(up);
        self.length_s -= d;
    }
    /// Bar position (1-based, fractional) of a time.
    pub fn s_to_bar(&self, s: f64) -> f64 {
        (s - self.bar1_offset_s) / self.bar_s() + 1.0
    }
    /// The song's first sample as a bar position: 1 when bar 1 starts the audio, lower when
    /// there is a lead-in before it. Sections can start here.
    pub fn first_line(&self) -> f64 {
        self.s_to_bar(0.0).min(1.0)
    }
    /// Number of whole or partial bars that hold audio.
    pub fn bar_count(&self) -> u32 {
        self.s_to_bar(self.length_s).ceil().max(1.0) as u32 - 1
    }
    /// "97.1" style position: bar and beat, both 1-based.
    pub fn bar_beat(&self, s: f64) -> (i64, u32) {
        let b = self.s_to_bar(s);
        let bar = b.floor() as i64;
        let beat = ((b - b.floor()) * self.beats_per_bar as f64).floor() as u32 + 1;
        (bar, beat.min(self.beats_per_bar))
    }
    pub fn track(&self, id: u32) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }
    pub fn track_mut(&mut self, id: u32) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }
    pub fn section_at_bar(&self, bar: f64) -> Option<&Section> {
        self.sections.iter().find(|s| bar >= s.start_bar && bar < s.end_bar)
    }
    pub fn group(&self, id: u32) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }
    pub fn group_mut(&mut self, id: u32) -> Option<&mut Group> {
        self.groups.iter_mut().find(|g| g.id == id)
    }
    pub fn group_of(&self, t: &Track) -> Option<&Group> {
        t.group_id.and_then(|g| self.group(g))
    }
    /// The group stack `t` runs through before its own. MIDI tracks (kits, keyboards) do not.
    pub fn stack_of(&self, t: &Track) -> Option<&Stack> {
        if t.midi.is_some() {
            return None;
        }
        self.group_of(t)?.stack.as_ref()
    }
    /// The guitar tone `t` plays through: its own when it has one, else its group's stack's.
    pub fn tone_of<'a>(&'a self, t: &'a Track) -> Option<&'a tone::Tone> {
        if !t.takes_a_tone() {
            return None;
        }
        t.tone.as_ref().or(self.stack_of(t).and_then(|s| s.tone.as_ref()))
    }
    /// The group whose stack has a tone for `t`, whether `t` plays it or one of its own.
    pub fn group_tone(&self, t: &Track) -> Option<&Group> {
        let g = self.group_of(t)?;
        (t.takes_a_tone() && g.stack.as_ref().is_some_and(|s| s.tone.is_some())).then_some(g)
    }
    /// The group whose stack holds the tone `t` plays, if one does: not when `t` has its own.
    pub fn tone_group(&self, t: &Track) -> Option<&Group> {
        if t.tone.is_some() {
            return None;
        }
        self.group_tone(t)
    }
    /// Sets the tone track `id` plays through, where it is kept: its group's stack or the track.
    pub fn set_tone(&mut self, id: u32, tone: tone::Tone) {
        let Some(t) = self.track(id) else { return };
        match self.tone_group(t).map(|g| g.id) {
            Some(g) => self.group_mut(g).unwrap().stack.as_mut().unwrap().tone = Some(tone),
            None => self.track_mut(id).unwrap().tone = Some(tone),
        }
    }
    /// Keeps stacks to one owner after a change. `before` is the song as it was.
    /// - A track that no longer runs through a group stack it did (it left the group, or the
    ///   stack was taken off the group) keeps that sound: with no tape, EQ or compressor of
    ///   its own it takes the group's, and it takes the group's tone.
    /// - A track that comes under a group stack with a tone plays the group's: it keeps none
    ///   of its own. One already under it keeps a tone it was given since.
    pub fn settle_stacks(&mut self, before: Option<&Song>) {
        if let Some(b) = before {
            for i in 0..self.tracks.len() {
                let Some(was) = b.track(self.tracks[i].id) else { continue };
                let Some(old) = b.stack_of(was) else { continue };
                let still = self.stack_of(&self.tracks[i]).is_some() && self.tracks[i].group_id == was.group_id;
                if still {
                    continue;
                }
                let joins = self.stack_of(&self.tracks[i]).is_some();
                let t = &mut self.tracks[i];
                if !t.has_own_effects() && !joins {
                    t.tape = old.tape.clone();
                    t.eq = old.eq.clone();
                    t.strip.comp = old.comp;
                }
                if t.takes_a_tone() && old.tone.is_some() && t.tone.is_none() {
                    t.tone = old.tone.clone();
                }
            }
        }
        let Some(b) = before else { return };
        let toned = |s: &Song, g: Option<u32>| g.filter(|g| s.group(*g).is_some_and(|g| g.stack.as_ref().is_some_and(|s| s.tone.is_some())));
        for i in 0..self.tracks.len() {
            let t = &self.tracks[i];
            let Some(g) = toned(self, t.group_id).filter(|_| t.midi.is_none() && t.tone.is_some()) else { continue };
            let was = b.track(t.id).and_then(|w| toned(b, w.group_id));
            if b.track(t.id).is_some() && was != Some(g) {
                self.tracks[i].tone = None;
            }
        }
    }
    /// Older songs kept a group's one sound as the same settings on every track: the first
    /// audio track's become the group's stack, and the tracks keep none of their own.
    fn migrate_shared(&mut self) {
        for gi in 0..self.groups.len() {
            if !std::mem::take(&mut self.groups[gi].was_shared) || self.groups[gi].stack.is_some() {
                continue;
            }
            let id = self.groups[gi].id;
            let Some(first) = self.tracks.iter().find(|t| t.group_id == Some(id) && t.midi.is_none()) else { continue };
            let mut stack = Stack::of(first);
            stack.tone = self.tracks.iter().find(|t| t.group_id == Some(id) && t.takes_a_tone()).and_then(|t| t.tone.clone());
            for t in self.tracks.iter_mut().filter(|t| t.group_id == Some(id) && t.midi.is_none()) {
                t.clear_own_effects();
                if stack.tone.is_some() {
                    t.tone = None;
                }
            }
            self.groups[gi].stack = Some(stack);
        }
    }
    /// What is wrong with how stacks sit on top of each other: (track id, sentence) for each
    /// track whose own stack repeats something its group's stack already does.
    pub fn stack_warnings(&self) -> Vec<(u32, String)> {
        let mut out = Vec::new();
        for t in &self.tracks {
            let (Some(g), Some(s)) = (self.group_of(t), self.stack_of(t)) else { continue };
            match s.doubled(&Stack::of(t)) {
                Err(_) => out.push((t.id, format!("{} has the same stack of its own as group {}: it runs through it twice", t.name, g.name))),
                Ok(d) if !d.is_empty() => out.push((t.id, format!("{} runs through {}: group {}'s and its own", t.name, d.join(" and "), g.name))),
                Ok(_) => {}
            }
        }
        out
    }
    /// The tracks in group `id`, left to right.
    pub fn members(&self, id: u32) -> impl Iterator<Item = &Track> {
        self.tracks.iter().filter(move |t| t.group_id == Some(id))
    }
    /// Whether anything (a track or a group) is soloed.
    pub fn any_solo(&self) -> bool {
        self.tracks.iter().any(|t| t.solo) || self.groups.iter().any(|g| g.solo)
    }
    /// Whether a track is heard as mute and solo stand (its own and its group's). A soloed group
    /// plays all its tracks.
    pub fn audible(&self, t: &Track) -> bool {
        let g = self.group_of(t);
        !t.mute && !g.is_some_and(|g| g.mute) && (!self.any_solo() || t.solo || g.is_some_and(|g| g.solo))
    }
    /// A name for a new group of these tracks: the role they share ("Guitars"), else "Group N".
    pub fn new_group_name(&self, tracks: &[&Track]) -> String {
        let plural = |r: Role| match r {
            Role::Drums => "Drums",
            Role::Bass => "Basses",
            Role::Guitar => "Guitars",
            Role::Keys => "Keys",
            Role::Synth => "Synths",
            Role::LeadVocal | Role::BackingVocal => "Vocals",
            Role::Percussion => "Percussion",
            Role::Strings => "Strings",
            Role::Other => "",
        };
        let vocal = |r: Role| matches!(r, Role::LeadVocal | Role::BackingVocal);
        let base = match tracks.first() {
            Some(f) if tracks.iter().all(|t| t.role == f.role || (vocal(t.role) && vocal(f.role))) && !plural(f.role).is_empty() => plural(f.role).to_string(),
            _ => "Group".to_string(),
        };
        let taken = |n: &str| self.groups.iter().any(|g| g.name.eq_ignore_ascii_case(n));
        if base != "Group" && !taken(&base) {
            return base;
        }
        (if base == "Group" { 1 } else { 2 }..).map(|n| format!("{base} {n}")).find(|n| !taken(n)).unwrap()
    }
    /// Moves a track to just before `before` (None: to the end). Groups stay whole: a grouped
    /// track only changes place inside its group, and an ungrouped one never lands inside a
    /// group (it goes in front of it). False if nothing moved.
    pub fn move_track(&mut self, id: u32, before: Option<u32>) -> bool {
        let Some(from) = self.tracks.iter().position(|t| t.id == id) else { return false };
        let order: Vec<u32> = self.tracks.iter().map(|t| t.id).collect();
        let t = self.tracks.remove(from);
        let mut at = before.and_then(|b| self.tracks.iter().position(|x| x.id == b)).unwrap_or(self.tracks.len());
        let run = |tracks: &[Track], g: u32| {
            let a = tracks.iter().position(|x| x.group_id == Some(g));
            a.map(|a| (a, tracks.iter().rposition(|x| x.group_id == Some(g)).unwrap() + 1))
        };
        match t.group_id.and_then(|g| run(&self.tracks, g)) {
            Some((a, z)) => at = at.clamp(a, z),
            None => {
                if at > 0 && at < self.tracks.len() && self.tracks[at].group_id.is_some() && self.tracks[at - 1].group_id == self.tracks[at].group_id {
                    at = run(&self.tracks, self.tracks[at].group_id.unwrap()).map_or(at, |r| r.0);
                }
            }
        }
        self.tracks.insert(at, t);
        self.tracks.iter().map(|t| t.id).ne(order)
    }
    /// Keeps groups tidy after an edit: drops groups with no tracks and links to missing groups,
    /// puts each group's tracks side by side (where its first track is), and lists the groups in
    /// track order.
    pub fn tidy_groups(&mut self) {
        let ids: Vec<u32> = self.groups.iter().map(|g| g.id).collect();
        for t in &mut self.tracks {
            if t.group_id.is_some_and(|g| !ids.contains(&g)) {
                t.group_id = None;
            }
        }
        let tracks = &self.tracks;
        self.groups.retain(|g| tracks.iter().any(|t| t.group_id == Some(g.id)));
        let old = std::mem::take(&mut self.tracks);
        let mut seen = Vec::new();
        for t in &old {
            match t.group_id {
                None => self.tracks.push(t.clone()),
                Some(g) if !seen.contains(&g) => {
                    seen.push(g);
                    self.tracks.extend(old.iter().filter(|x| x.group_id == Some(g)).cloned());
                }
                Some(_) => {}
            }
        }
        self.groups.sort_by_key(|g| seen.iter().position(|x| *x == g.id));
    }

    pub fn load(song_dir: &Path) -> Result<Song, Error> {
        let path = song_dir.join(SONG_FILE);
        let text = std::fs::read_to_string(&path).map_err(|source| Error::Io { path: path.clone(), source })?;
        let mut song: Song = serde_json::from_str(&text).map_err(|source| Error::Json { path, source })?;
        song.tidy_groups();
        song.migrate_shared();
        Ok(song)
    }

    /// Writes the document atomically (temp file + rename).
    pub fn save(&self, song_dir: &Path) -> Result<(), Error> {
        let path = song_dir.join(SONG_FILE);
        let tmp = song_dir.join(format!("{SONG_FILE}.tmp"));
        let text = serde_json::to_string_pretty(self).map_err(|source| Error::Json { path: path.clone(), source })?;
        std::fs::write(&tmp, text).map_err(|source| Error::Io { path: tmp.clone(), source })?;
        std::fs::rename(&tmp, &path).map_err(|source| Error::Io { path, source })
    }
}

/// Parses the BPM out of a stem zip name: "First Song Stems (133BPM).zip" → 133.0,
/// "Second Song Stems (110.99999999999999BPM).zip" → 111.0 (float noise in the name is rounded to
/// 0.001 BPM).
pub fn bpm_from_name(name: &str) -> Option<f64> {
    let upper = name.to_uppercase();
    let end = upper.find("BPM)")?;
    let start = upper[..end].rfind('(')? + 1;
    let v: f64 = name[start..end].trim().parse().ok()?;
    if !(30.0..=300.0).contains(&v) {
        return None;
    }
    Some((v * 1000.0).round() / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song() -> Song {
        Song {
            name: "T".into(),
            album: "A".into(),
            sample_rate: 48_000,
            length_s: 295.016,
            bpm: 121.0,
            beats_per_bar: 4,
            bar1_offset_s: 0.115,
            sync_mode: SyncMode::FixedTempo,
            sync: None,
            tracks: vec![],
            sections: vec![],
            imported_from: None,
            click: Click::default(),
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
    fn a_stretch_can_have_its_own_tempo() {
        let mut s = song();
        s.set_tempo_section(0.5, 5.0, 80.0).unwrap();
        assert_eq!((s.bpm_at(0.2), s.bpm_at(0.5), s.bpm_at(4.99), s.bpm_at(5.0)), (121.0, 80.0, 80.0, 121.0));
        let beats: Vec<f64> = s.tempo_sections[0].beats().map(|(_, t)| t).collect();
        assert_eq!(beats, vec![0.5, 1.25, 2.0, 2.75, 3.5, 4.25], "its beats count from its start");
        // Bar numbers stay on the song's grid.
        assert_eq!(s.bar_to_s(1.0), 0.115);
        // A new one takes the place of what it overlaps; clearing part of one keeps its beats.
        s.set_tempo_section(10.0, 20.0, 100.0).unwrap();
        s.set_tempo_section(4.0, 12.0, 90.0).unwrap();
        let r3 = |x: f64| (x * 1000.0).round() / 1000.0;
        let got = |s: &Song| s.tempo_sections.iter().map(|r| (r3(r.from_s), r3(r.to_s), r.bpm)).collect::<Vec<_>>();
        assert_eq!(got(&s), vec![(0.5, 4.0, 80.0), (4.0, 12.0, 90.0), (12.4, 20.0, 100.0)], "100 BPM beats are 0.6 s from 10: the rest starts on the next one");
        assert_eq!(s.clear_tempo(0.0, 15.1), 3);
        assert_eq!(got(&s), vec![(15.4, 20.0, 100.0)]);
        assert!(s.set_tempo_section(1.0, 1.2, 80.0).is_err() && s.set_tempo_section(1.0, 9.0, 500.0).is_err());
        // Edits of the song's time take it along.
        s.insert_time(2.0, 1.0, None);
        assert_eq!(got(&s), vec![(16.4, 21.0, 100.0)]);
        s.remove_time(0.0, 1.0);
        assert_eq!(got(&s), vec![(15.4, 20.0, 100.0)]);
        s.remove_time(15.0, 21.0);
        assert!(s.tempo_sections.is_empty());
    }

    #[test]
    fn bpm_from_zip_names() {
        assert_eq!(bpm_from_name("First Song Stems (121BPM).zip"), Some(121.0));
        assert_eq!(bpm_from_name("Second Song Stems (110.99999999999999BPM).zip"), Some(111.0));
        assert_eq!(bpm_from_name("Third Song (full) Stems (125.00000000000001BPM).zip"), Some(125.0));
        assert_eq!(bpm_from_name("First Song Stems.zip"), None);
        assert_eq!(bpm_from_name("Mark Bowen (Cover) Stems (74BPM).zip"), Some(74.0));
    }

    #[test]
    fn bar_time_round_trip() {
        let s = song();
        assert!((s.bar_to_s(1.0) - 0.115).abs() < 1e-12);
        assert!((s.bar_to_s(97.0) - (0.115 + 96.0 * 240.0 / 121.0)).abs() < 1e-9);
        for b in [1.0, 2.5, 82.0, 149.25] {
            assert!((s.s_to_bar(s.bar_to_s(b)) - b).abs() < 1e-9);
        }
        assert_eq!(s.bar_beat(s.bar_to_s(97.0) + 0.001), (97, 1));
        assert_eq!(s.bar_beat(s.bar_to_s(94.0) + 2.0 * 60.0 / 121.0 + 0.001), (94, 3));
        assert_eq!(s.bar_count(), 149);
    }

    #[test]
    fn roles_from_stem_names() {
        assert_eq!(Role::from_stem_name("0 Lead Vocals.wav"), Role::LeadVocal);
        assert_eq!(Role::from_stem_name("1 Backing Vocals.wav"), Role::BackingVocal);
        assert_eq!(Role::from_stem_name("5 Keyboard.wav"), Role::Keys);
        assert_eq!(Role::from_stem_name("Breed Not Like Me (Cover) (Percussion).wav"), Role::Percussion);
    }

    fn total(c: &[Clip]) -> f64 {
        c.iter().map(|c| c.len_s).sum()
    }

    #[test]
    fn room_put_in_before_bar_1_makes_the_lead_in_longer() {
        let mut s = song();
        s.bpm = 120.0;
        s.beats_per_bar = 4;
        s.bar1_offset_s = 0.5;
        s.length_s = 100.0;
        let mut t: Track = serde_json::from_str(r#"{"id":1,"name":"Drums","role":"drums","source":"stem","file":"a.wav","gain_db":0.0,"pan":0.0,"mute":false,"solo":false}"#).unwrap();
        t.clips = Some(vec![Clip::whole(100.0)]);
        s.tracks.push(t);
        s.sections = vec![
            Section { name: "Lead-in".into(), start_bar: 0.75, end_bar: 1.0, note: String::new() },
            Section { name: "Intro".into(), start_bar: 1.0, end_bar: 5.0, note: String::new() },
        ];
        // A bar at the song's first sample: the music moves 2 s later and bar 1 with it.
        s.insert_time(0.0, 2.0, None);
        let got: Vec<(f64, f64, f64)> = s.tracks[0].clips().iter().map(|c| (c.start_s, c.src_s, c.len_s)).collect();
        assert_eq!(got, vec![(2.0, 0.0, 100.0)]);
        assert_eq!((s.bar1_offset_s, s.length_s), (2.5, 102.0));
        assert_eq!((s.sections[0].start_bar, s.sections[0].end_bar), (-0.25, 1.0));
        assert_eq!((s.sections[1].start_bar, s.sections[1].end_bar), (1.0, 5.0));
    }

    #[test]
    fn inserting_a_copied_bar_moves_everything_after_it_later() {
        let mut s = song();
        s.bpm = 120.0;
        s.beats_per_bar = 4;
        s.bar1_offset_s = 0.5;
        s.length_s = 100.0;
        let mut t: Track = serde_json::from_str(r#"{"id":1,"name":"Drums","role":"drums","source":"stem","file":"a.wav","gain_db":0.0,"pan":0.0,"mute":false,"solo":false}"#).unwrap();
        t.clips = Some(vec![Clip::whole(100.0)]);
        s.tracks.push(t);
        s.sections = vec![
            Section { name: "Intro".into(), start_bar: 1.0, end_bar: 5.0, note: String::new() },
            Section { name: "Verse".into(), start_bar: 5.0, end_bar: 9.0, note: String::new() },
        ];
        // A copy of bar 4 (6.5–8.5 s) goes in at bar 1 (0.5 s).
        s.insert_time(0.5, 2.0, Some(6.5));
        let c = s.tracks[0].clips();
        let got: Vec<(f64, f64, f64)> = c.iter().map(|c| (c.start_s, c.src_s, c.len_s)).collect();
        assert_eq!(got, vec![(0.0, 0.0, 0.5), (0.5, 6.5, 2.0), (2.5, 0.5, 99.5)]);
        assert_eq!(s.length_s, 102.0);
        assert_eq!((s.sections[0].start_bar, s.sections[0].end_bar), (1.0, 6.0));
        assert_eq!((s.sections[1].start_bar, s.sections[1].end_bar), (6.0, 10.0));
        // Without a copy the room is empty.
        s.insert_time(2.5, 2.0, None);
        let got: Vec<(f64, f64)> = s.tracks[0].clips().iter().map(|c| (c.start_s, c.src_s)).collect();
        assert_eq!(got, vec![(0.0, 0.0), (0.5, 6.5), (4.5, 0.5)]);
    }

    #[test]
    fn slipping_moves_the_audio_after_a_point_and_leaves_the_bars() {
        let mut s = song();
        s.bpm = 120.0;
        s.beats_per_bar = 4;
        s.length_s = 100.0;
        let mut t: Track = serde_json::from_str(r#"{"id":1,"name":"Drums","role":"drums","source":"stem","file":"a.wav","gain_db":0.0,"pan":0.0,"mute":false,"solo":false}"#).unwrap();
        t.clips = Some(vec![Clip::whole(100.0)]);
        s.tracks.push(t);
        s.sections = vec![Section { name: "Verse".into(), start_bar: 5.0, end_bar: 30.0, note: String::new() }];
        s.slip(40.0, 0.25);
        let got: Vec<(f64, f64, f64)> = s.tracks[0].clips().iter().map(|c| (c.start_s, c.src_s, c.len_s)).collect();
        // The first clip plays on through the gap; the second starts late with the same audio.
        assert_eq!(got, vec![(0.0, 0.0, 40.25), (40.25, 40.0, 60.0)]);
        assert_eq!((s.tracks[0].clips()[0].fade_out_s, s.tracks[0].clips()[1].fade_in_s), (0.005, 0.005));
        assert_eq!((s.sections[0].start_bar, s.sections[0].end_bar, s.length_s), (5.0, 30.0, 100.25));
        s.slip(40.0, -0.25);
        let got: Vec<(f64, f64, f64)> = s.tracks[0].clips().iter().map(|c| (c.start_s, c.src_s, c.len_s)).collect();
        assert_eq!(got, vec![(0.0, 0.0, 40.0), (40.0, 40.0, 60.0)]);
    }

    #[test]
    fn removing_the_lead_in_starts_the_song_on_bar_1() {
        let mut s = song();
        s.bpm = 120.0;
        s.beats_per_bar = 4;
        s.bar1_offset_s = 0.5;
        s.length_s = 100.0;
        let mut t: Track = serde_json::from_str(r#"{"id":1,"name":"Drums","role":"drums","source":"stem","file":"a.wav","gain_db":0.0,"pan":0.0,"mute":false,"solo":false}"#).unwrap();
        t.clips = Some(vec![Clip::whole(100.0)]);
        s.tracks.push(t);
        s.sections = vec![
            Section { name: "Intro".into(), start_bar: 1.0, end_bar: 5.0, note: String::new() },
            Section { name: "Verse".into(), start_bar: 5.0, end_bar: 9.0, note: String::new() },
        ];
        s.remove_time(0.0, 0.5);
        let c = &s.tracks[0].clips()[0];
        assert_eq!((c.start_s, c.src_s, c.len_s, c.fade_in_s), (0.0, 0.5, 99.5, 0.005));
        assert_eq!((s.bar1_offset_s, s.length_s), (0.0, 99.5));
        assert_eq!((s.sections[0].start_bar, s.sections[0].end_bar), (1.0, 5.0));
        // A bar taken out later moves what follows up and shrinks the section it was in.
        s.remove_time(2.0, 4.0);
        assert_eq!((s.sections[0].end_bar, s.sections[1].start_bar, s.sections[1].end_bar), (4.0, 4.0, 8.0));
        assert_eq!(s.length_s, 97.5);
    }

    #[test]
    fn split_keeps_audio_continuous() {
        let mut c = vec![Clip { fade_in_s: 1.0, fade_out_s: 2.0, ..Clip::whole(100.0) }];
        assert_eq!(clip_edit::split(&mut c, 40.0), 1);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].start_s, c[0].len_s, c[0].fade_in_s, c[0].fade_out_s), (0.0, 40.0, 1.0, 0.0));
        assert_eq!((c[1].start_s, c[1].src_s, c[1].len_s, c[1].fade_in_s, c[1].fade_out_s), (40.0, 40.0, 60.0, 0.0, 2.0));
        assert_eq!(clip_edit::split(&mut c, 40.0), 0, "already split there");
        assert_eq!(total(&c), 100.0);
    }

    #[test]
    fn cut_removes_a_range_across_clips() {
        let mut c = vec![Clip::whole(100.0)];
        clip_edit::split(&mut c, 50.0);
        clip_edit::cut(&mut c, 30.0, 60.0);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].start_s, c[0].end_s()), (0.0, 30.0));
        assert_eq!((c[1].start_s, c[1].src_s, c[1].end_s()), (60.0, 60.0, 100.0));
        // Cutting where nothing plays changes nothing.
        assert_eq!(clip_edit::cut(&mut c, 35.0, 55.0), 0);
    }

    #[test]
    fn mute_region_splits_and_mutes_only_inside() {
        let mut c = vec![Clip::whole(100.0)];
        assert_eq!(clip_edit::mute(&mut c, 10.0, 20.0, true), 1);
        assert_eq!(c.iter().map(|c| c.mute).collect::<Vec<_>>(), vec![false, true, false]);
        assert_eq!(total(&c), 100.0);
    }

    #[test]
    fn trim_stops_at_the_file_and_the_neighbours() {
        let mut c = vec![Clip::whole(100.0)];
        clip_edit::cut(&mut c, 40.0, 60.0);
        // The first clip can't grow into the second, nor before the file's start.
        assert_eq!(clip_edit::trim(&mut c, 0, Some(-5.0), Some(80.0), 100.0), (0.0, 60.0));
        // Shrink the second clip from the top: its source moves with it.
        assert_eq!(clip_edit::trim(&mut c, 1, Some(70.0), None, 100.0), (70.0, 100.0));
        assert_eq!(c[1].src_s, 70.0);
        // ...and it can grow back only as far as the first clip's end.
        assert_eq!(clip_edit::trim(&mut c, 1, Some(10.0), Some(200.0), 100.0), (60.0, 100.0));
        assert_eq!(c[1].src_s, 60.0);
    }

    #[test]
    fn fades_fit_inside_the_clip() {
        let mut c = Clip::whole(10.0);
        clip_edit::set_fades(&mut c, Some(4.0), Some(8.0));
        assert_eq!((c.fade_in_s, c.fade_out_s), (2.0, 8.0));
        clip_edit::set_fades(&mut c, Some(9.0), None);
        assert_eq!((c.fade_in_s, c.fade_out_s), (9.0, 1.0));
    }

    #[test]
    fn fade_out_mid_clip_then_silence() {
        // Whole 100 s file; fade out 32..34 s, silent until 50 s, back after.
        let mut v = vec![Clip::whole(100.0)];
        clip_edit::fade_out(&mut v, 32.0, 34.0, Some(50.0)).unwrap();
        let spans: Vec<(f64, f64)> = v.iter().map(|c| (c.start_s, c.end_s())).collect();
        assert_eq!(spans, vec![(0.0, 32.0), (32.0, 34.0), (50.0, 100.0)]);
        assert_eq!(v[1].fade_out_s, 2.0);
        assert_eq!(v[1].src_s, 32.0);
        // Default: silent for the rest of the clip.
        let mut v = vec![Clip::whole(100.0)];
        clip_edit::fade_out(&mut v, 32.0, 34.0, None).unwrap();
        assert_eq!(v.last().unwrap().end_s(), 34.0);
    }

    #[test]
    fn remove_time_closes_the_gap() {
        // One clip 0–100 s, and a second clip 120–150 s.
        let mut v = vec![Clip::whole(100.0), Clip { start_s: 120.0, src_s: 120.0, ..Clip::whole(30.0) }];
        clip_edit::remove_time(&mut v, 40.0, 60.0);
        assert_eq!(v.len(), 3);
        assert_eq!((v[0].start_s, v[0].len_s), (0.0, 40.0));
        // The audio from 60 s now plays at 40 s.
        assert_eq!((v[1].start_s, v[1].src_s, v[1].len_s), (40.0, 60.0, 40.0));
        assert_eq!((v[2].start_s, v[2].src_s), (100.0, 120.0));
    }

    #[test]
    fn fade_in_mid_clip_after_silence() {
        let mut v = vec![Clip::whole(100.0)];
        clip_edit::fade_in(&mut v, 20.0, 23.0, Some(10.0)).unwrap();
        let spans: Vec<(f64, f64)> = v.iter().map(|c| (c.start_s, c.end_s())).collect();
        assert_eq!(spans, vec![(0.0, 10.0), (20.0, 23.0), (23.0, 100.0)]);
        assert_eq!(v[1].fade_in_s, 3.0);
        assert!(clip_edit::fade_in(&mut vec![], 1.0, 2.0, None).is_err());
    }

    #[test]
    fn old_songs_load_without_clips() {
        let json = r#"{"id":1,"name":"Drums","role":"drums","source":"stem","file":"audio/d.wav","gain_db":0.0,"mute":false,"solo":false}"#;
        let t: Track = serde_json::from_str(json).unwrap();
        assert!(t.clips.is_none());
    }

    #[test]
    fn save_and_load() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-model-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = song();
        s.save(&dir).unwrap();
        assert_eq!(Song::load(&dir).unwrap(), s);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn positions_and_snap() {
        use super::*;
        assert_eq!(fmt_position(17.0, 4), "bar 17");
        assert_eq!(fmt_position(16.75, 4), "bar 16 beat 4");
        assert_eq!(fmt_position(16.875, 4), "bar 16 beat 4½");
        assert_eq!(fmt_position(16.0625, 4), "bar 16 beat 1¼");
        assert_eq!(Snap::Beat.apply(16.8, 4), 16.75);
        assert_eq!(Snap::Bar.apply(16.6, 4), 17.0);
        assert_eq!(Snap::Off.apply(16.61, 4), 16.61);
        let s = Section { name: "A".into(), start_bar: 16.75, end_bar: 33.0, note: String::new() };
        assert_eq!(s.span(4), "bar 16 beat 4 → bar 33");
        let w = Section { start_bar: 17.0, ..s };
        assert_eq!(w.span(4), "bars 17–32");
        // Old song files stored whole bars as integers.
        let old: Section = serde_json::from_str(r#"{"name":"V","start_bar":17,"end_bar":33}"#).unwrap();
        assert_eq!(old.end_bar, 33.0);
    }
}

/// A pan position as a desk shows it: "C", "L30", "R100" (−1…+1 → L100…R100).
pub fn pan_label(pan: f32) -> String {
    let n = (pan.clamp(-1.0, 1.0) * 100.0).round() as i32;
    match n {
        0 => "C".into(),
        n if n < 0 => format!("L{}", -n),
        n => format!("R{n}"),
    }
}

/// A typed pan position: "C", "L30", "r 15", "-30", "+20", "30" (no side = right). None if unreadable.
pub fn parse_pan(s: &str) -> Option<f32> {
    let s = s.trim().to_lowercase().replace('−', "-");
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if s == "c" || s == "center" || s == "centre" || s == "0" {
        return Some(0.0);
    }
    let (sign, num) = if let Some(r) = s.strip_prefix('l') { (-1.0, r) } else if let Some(r) = s.strip_prefix('r') { (1.0, r) } else { (1.0, s) };
    let v: f32 = num.trim().trim_end_matches('%').trim().parse().ok()?;
    v.is_finite().then(|| (sign * v / 100.0).clamp(-1.0, 1.0))
}

#[cfg(test)]
mod pan_tests {
    use super::*;

    #[test]
    fn pan_text() {
        assert_eq!(pan_label(0.0), "C");
        assert_eq!(pan_label(-0.3), "L30");
        assert_eq!(pan_label(1.0), "R100");
        assert_eq!(parse_pan("L30"), Some(-0.3));
        assert_eq!(parse_pan("r 15"), Some(0.15));
        assert_eq!(parse_pan("-50"), Some(-0.5));
        assert_eq!(parse_pan("c"), Some(0.0));
        assert_eq!(parse_pan("L200"), Some(-1.0));
        assert_eq!(parse_pan("left"), None);
    }
    #[test]
    fn the_first_section_can_start_in_the_lead_in() {
        let secs = vec![Section { name: "Intro".into(), start_bar: 1.0, end_bar: 13.0, note: String::new() }];
        let (lo, hi, nb) = section_edge_range(&secs, 0, true, -2.086, 144.0, 1.0);
        assert_eq!((lo, hi, nb), (-2.086, 12.0, None));
        let lead = Section { name: "Lead-in".into(), start_bar: -2.086, end_bar: 1.0, note: String::new() };
        assert_eq!(lead.span(4), "lead-in → bar 1");
    }

}

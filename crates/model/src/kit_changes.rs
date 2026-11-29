//! What a kit's mix changes: each way it differs from the kit's own sound, in plain words (the
//! Kit view's "What changed" list), the mix with one of them taken back (to hear what it
//! does), and whole-kit setups: big moves in one step.

use crate::{DrumReverb, DrumShape, KIT_MICS, KIT_PARTS, KitBus, KitMix, MicKind, MicMix, MicModel, PartMix, RoomSize};
use serde::Serialize;

/// One way a kit's mix differs from the kit's own sound.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KitChange {
    /// What to pass to take it back or hear without it: "mic:SnareTop", "part:Kick", "room",
    /// "overheads", "bus" or "reverb".
    pub key: String,
    /// What was changed ("Snare top mic").
    pub what: String,
    /// The change in words ("MD 421, 3 cm, edge, +2 dB").
    pub text: String,
}

fn db(v: f32) -> String {
    format!("{v:+.1} dB").replace('-', "−")
}

/// A mic channel's name spaced out: "SnareTop" → "Snare top", "OHLeft" → "Overhead left".
pub fn mic_title(name: &str) -> String {
    let n = name.replace("KDrum", "Kick ").replace("OH", "Overhead ").replace("Amb", "Room ").replace("FTom", "Floor tom ");
    let mut out = String::new();
    for (i, c) in n.chars().enumerate() {
        if i > 0 && (c.is_uppercase() || c.is_ascii_digit()) && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push(if i > 0 { c.to_ascii_lowercase() } else { c });
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl KitMix {
    /// Every way this mix differs from the kit's own sound, for a kit whose mic channels are
    /// `mics`: the mics first, then the drums, the room, the overheads, the bus and the reverb.
    pub fn changes(&self, mics: &[String]) -> Vec<KitChange> {
        let mut out = Vec::new();
        for (name, m) in mics.iter().zip(&self.mics) {
            if *m == MicMix::default() {
                continue;
            }
            let mut w = Vec::new();
            if let Some(x) = m.model {
                w.push(x.name().to_string());
            }
            let place = m.place_text(MicKind::of(name));
            if !place.is_empty() {
                w.push(place);
            }
            if m.level != 0.0 {
                w.push(db(m.level));
            }
            if let Some(p) = m.pan {
                w.push(if p.abs() < 0.05 { "in the middle".to_string() } else { format!("{:.0}% {}", p.abs() * 100.0, if p < 0.0 { "left" } else { "right" }) });
            }
            if m.flip {
                w.push("polarity flipped".into());
            }
            if m.mute {
                w.push("silent".into());
            }
            if m.solo {
                w.push("solo".into());
            }
            out.push(KitChange { key: format!("mic:{name}"), what: format!("{} mic", mic_title(name)), text: w.join(", ") });
        }
        for (i, part) in KIT_PARTS.iter().enumerate() {
            let (p, s) = (self.parts[i], self.shape[i]);
            if p == PartMix::default() && s == DrumShape::default() {
                continue;
            }
            let mut w = Vec::new();
            if p.level != 0.0 {
                w.push(db(p.level));
            }
            for (label, v) in [("lows", p.low), ("mids", p.mid), ("highs", p.high)] {
                if v != 0.0 {
                    w.push(format!("{label} {}", db(v)));
                }
            }
            for (label, v) in [("attack", s.attack), ("sustain", s.sustain), ("reverb send", s.send)] {
                if v != 0.0 {
                    w.push(format!("{label} {}", db(v)));
                }
            }
            if s.ring_db != 0.0 {
                w.push(format!("{:.0} Hz {}", s.ring_hz, db(s.ring_db)));
            }
            if s.gate > 0.0 {
                w.push(format!("gate {:.0}%", s.gate * 100.0));
            }
            if s.squeeze > 0.0 {
                w.push(format!("compression {:.0}%", s.squeeze * 100.0));
            }
            out.push(KitChange { key: format!("part:{part}"), what: part.to_string(), text: w.join(", ") });
        }
        let b = self.bus;
        if b.room_m != 0.0 || b.room_size != RoomSize::Own {
            let mut w = Vec::new();
            if b.room_m != 0.0 {
                w.push(format!("mics {:.1} m further back", b.room_m));
            }
            if b.room_size != RoomSize::Own {
                w.push(format!("a {} room around them", b.room_size.id()));
            }
            out.push(KitChange { key: "room".into(), what: "The room".into(), text: w.join(", ") });
        }
        if b.width != 1.0 {
            out.push(KitChange { key: "overheads".into(), what: "Overheads' width".into(), text: format!("{:.0}% wide", b.width * 100.0) });
        }
        if b.drive != 0.0 || b.smash != 0.0 {
            let mut w = Vec::new();
            if b.drive != 0.0 {
                w.push(format!("drive {}", db(b.drive)));
            }
            if b.smash != 0.0 {
                w.push(format!("smash {}", db(b.smash)));
            }
            out.push(KitChange { key: "bus".into(), what: "Whole kit".into(), text: w.join(", ") });
        }
        if self.reverb.amount > 0.0 {
            out.push(KitChange { key: "reverb".into(), what: "Reverb".into(), text: format!("{:?} {:.0}%, {:.1} s", self.reverb.kind, self.reverb.amount * 100.0, self.reverb.decay_s).to_lowercase() });
        }
        out
    }

    /// This mix with the change `key` (see [`KitChange::key`]) taken back to the kit's own;
    /// none if there is no such thing in a kit with these `mics`.
    pub fn without(&self, key: &str, mics: &[String]) -> Option<KitMix> {
        let mut m = *self;
        let key = key.trim();
        if let Some(name) = key.strip_prefix("mic:") {
            let i = mics.iter().take(KIT_MICS).position(|n| n.eq_ignore_ascii_case(name.trim()))?;
            m.mics[i] = MicMix::default();
        } else if let Some(part) = key.strip_prefix("part:") {
            let i = KitMix::part_index(part)?;
            m.parts[i] = PartMix::default();
            m.shape[i] = DrumShape::default();
        } else {
            match key.to_lowercase().as_str() {
                "room" => {
                    m.bus.room_m = 0.0;
                    m.bus.room_size = RoomSize::Own;
                }
                "overheads" => m.bus.width = 1.0,
                "bus" => {
                    m.bus.drive = 0.0;
                    m.bus.smash = 0.0;
                }
                "reverb" => m.reverb = DrumReverb::default(),
                _ => return None,
            }
        }
        Some(m)
    }
}

/// A whole-kit setup: where the mics stand, which they are, the room and the balance, set in
/// one step. Each is far from the others, to show how far the kit can move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KitSetup {
    TightDry,
    ModernMetal,
    BigRoom,
    Garage,
    ThreeMics,
}

impl KitSetup {
    pub const ALL: [KitSetup; 5] = [KitSetup::TightDry, KitSetup::ModernMetal, KitSetup::BigRoom, KitSetup::Garage, KitSetup::ThreeMics];
    pub fn id(self) -> &'static str {
        ["tight_dry", "modern_metal", "big_room", "garage", "three_mics"][self as usize]
    }
    pub fn name(self) -> &'static str {
        ["Tight & dry", "Modern metal", "Big room", "Garage", "Three mics"][self as usize]
    }
    pub fn about(self) -> &'static str {
        [
            "Close mics right on the heads, gated, no room at all: every hit separate and up front.",
            "Clicky kick, cracking snare, bright low overheads and a medium room under a harder smash.",
            "The mics pulled back, the room mics far down a large room and turned up: huge and roomy.",
            "Dark ribbon overheads, a small room turned up, driven hard: rough and live.",
            "Two overheads and the kick, nothing else: the kit as one instrument, old-record style.",
        ][self as usize]
    }
    pub fn find(s: &str) -> Option<KitSetup> {
        let k = |x: &str| x.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase();
        KitSetup::ALL.into_iter().find(|x| k(x.id()) == k(s) || k(x.name()) == k(s))
    }

    /// The setup as a mix of a kit whose mic channels are `mics`. It replaces the mics, the
    /// drums' levels and shapes, the room and the bus, and keeps `from`'s reverb.
    pub fn mix(self, mics: &[String], from: &KitMix) -> KitMix {
        let mut m = KitMix { reverb: from.reverb, ..KitMix::default() };
        let is = |name: &str, words: &[&str]| words.iter().any(|w| name.to_lowercase().contains(w));
        let mut each = |f: &dyn Fn(&str, &mut MicMix)| {
            for (name, mic) in mics.iter().zip(m.mics.iter_mut()) {
                f(name, mic);
            }
        };
        let place = |mic: &mut MicMix, model: Option<MicModel>, distance: f32, position: f32| {
            mic.model = model;
            mic.distance = distance;
            mic.position = position;
        };
        const KICK: &[&str] = &["kdrum", "kick"];
        let (gate, open) = (|s: &mut DrumShape, attack: f32, sustain: f32| *s = DrumShape { attack, sustain, gate: 1.0, ..DrumShape::default() }, |s: &mut DrumShape, attack: f32, sustain: f32| *s = DrumShape { attack, sustain, ..DrumShape::default() });
        match self {
            KitSetup::TightDry => {
                each(&|n, mic| match MicKind::of(n) {
                    MicKind::Room => mic.mute = true,
                    MicKind::Overhead => place(mic, Some(MicModel::Km184), -0.7, 0.0),
                    MicKind::Close if is(n, KICK) => place(mic, Some(MicModel::Beta52), -0.8, -0.6),
                    MicKind::Close if is(n, &["snare"]) => place(mic, Some(MicModel::Sm57), -0.8, -0.5),
                    MicKind::Close if is(n, &["tom"]) => place(mic, Some(MicModel::Md421), -0.7, -0.4),
                    MicKind::Close => place(mic, Some(MicModel::C451), -0.5, 0.0),
                });
                for i in 0..3 {
                    gate(&mut m.shape[i], 4.0, -5.0);
                }
                for i in 0..4 {
                    m.parts[i].level = -3.5;
                }
                m.parts[4].level = -8.0;
                m.parts[5].level = -24.0;
                m.bus = KitBus { drive: -2.0, smash: -6.0, ..KitBus::default() };
            }
            KitSetup::ModernMetal => {
                each(&|n, mic| match MicKind::of(n) {
                    MicKind::Room => place(mic, Some(MicModel::U87), 0.0, 0.0),
                    MicKind::Overhead => place(mic, Some(MicModel::C451), -0.6, 0.0),
                    MicKind::Close if is(n, KICK) => place(mic, Some(MicModel::Beta52), -1.0, -1.0),
                    MicKind::Close if is(n, &["snare"]) => place(mic, Some(MicModel::Sm57), -0.6, -0.3),
                    MicKind::Close if is(n, &["tom"]) => place(mic, Some(MicModel::E604), -0.6, -0.5),
                    MicKind::Close => place(mic, Some(MicModel::Km184), 0.0, 0.0),
                });
                gate(&mut m.shape[0], 6.0, -3.0);
                gate(&mut m.shape[2], 4.0, 0.0);
                open(&mut m.shape[1], 6.0, 0.0);
                m.parts[0].level = -4.0;
                m.parts[1].level = -4.0;
                for i in 2..5 {
                    m.parts[i].level = -6.5;
                }
                m.parts[5].level = -2.0;
                m.bus = KitBus { smash: 2.0, room_m: 5.0, room_size: RoomSize::Medium, ..KitBus::default() };
            }
            KitSetup::BigRoom => {
                each(&|n, mic| match MicKind::of(n) {
                    MicKind::Room => place(mic, Some(MicModel::U87), 0.0, 0.0),
                    MicKind::Overhead => place(mic, Some(MicModel::R121), 0.8, 0.0),
                    MicKind::Close if is(n, KICK) => place(mic, Some(MicModel::U47Fet), 0.6, 0.3),
                    MicKind::Close if is(n, &["tom"]) => place(mic, Some(MicModel::Md421), 0.5, 0.2),
                    MicKind::Close => place(mic, None, 0.5, 0.2),
                });
                for i in 0..3 {
                    open(&mut m.shape[i], -2.0, 5.0);
                }
                m.parts[0].level = -5.0;
                m.parts[1].level = -7.0;
                m.parts[2].level = -5.0;
                m.parts[3].level = -5.0;
                m.parts[4].level = -3.0;
                m.parts[5].level = 5.0;
                m.bus = KitBus { room_m: 10.0, room_size: RoomSize::Large, ..KitBus::default() };
            }
            KitSetup::Garage => {
                each(&|n, mic| match MicKind::of(n) {
                    MicKind::Room => place(mic, Some(MicModel::Sm57), 0.0, 0.0),
                    MicKind::Overhead => place(mic, Some(MicModel::Coles4038), 0.3, 0.0),
                    MicKind::Close if is(n, KICK) => place(mic, Some(MicModel::D112), 0.7, 0.6),
                    MicKind::Close if is(n, &["snare"]) => place(mic, Some(MicModel::Sm57), 0.4, 0.7),
                    MicKind::Close if is(n, &["tom"]) => place(mic, Some(MicModel::Sm57), 0.4, 0.5),
                    MicKind::Close => mic.mute = true,
                });
                m.parts[0].level = -2.0;
                m.parts[1].level = -7.0;
                m.parts[2].level = -9.0;
                m.parts[4].level = -1.0;
                m.parts[5].level = 3.0;
                m.bus = KitBus { drive: 4.0, smash: 4.0, room_m: 3.0, width: 0.6, room_size: RoomSize::Small };
            }
            KitSetup::ThreeMics => {
                each(&|n, mic| match MicKind::of(n) {
                    MicKind::Room => mic.mute = true,
                    MicKind::Overhead if is(n, &["center", "centre"]) => mic.mute = true,
                    MicKind::Overhead => place(mic, Some(MicModel::Coles4038), 0.5, 0.0),
                    MicKind::Close if is(n, KICK) => place(mic, Some(MicModel::U47Fet), 0.4, 0.4),
                    MicKind::Close => mic.mute = true,
                });
                m.parts[0].level = -2.0;
                m.parts[4].level = 6.0;
                m.bus = KitBus { drive: 2.0, smash: 2.0, width: 0.7, ..KitBus::default() };
            }
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crocell() -> Vec<String> {
        ["AmbLeft", "AmbRight", "OHLeft", "OHRight", "OHCenter", "Hihat", "Ride", "SnareTop", "SnareBottom", "Tom1", "Tom2", "FTom1", "FTom2", "KDrumInside", "KDrumOutside", "KDrumDirect"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_kits_own_sound_has_no_changes() {
        assert!(KitMix::default().changes(&crocell()).is_empty());
    }

    #[test]
    fn every_change_can_be_taken_back() {
        let mics = crocell();
        for setup in KitSetup::ALL {
            let mut m = setup.mix(&mics, &KitMix::default());
            m.reverb.amount = 0.3;
            let changes = m.changes(&mics);
            assert!(changes.len() >= 4, "{}: {} changes", setup.name(), changes.len());
            for c in &changes {
                assert!(!c.text.is_empty(), "{}: {} says nothing", setup.name(), c.key);
                let less = m.without(&c.key, &mics).unwrap_or_else(|| panic!("{} cannot be taken back", c.key));
                assert!(!less.changes(&mics).iter().any(|x| x.key == c.key), "{} is still there", c.key);
                m = less;
            }
            assert!(m.is_flat(), "{}: something is left after taking every change back", setup.name());
        }
        assert!(KitMix::default().without("nonsense", &mics).is_none());
    }

    #[test]
    fn mics_read_as_words() {
        assert_eq!(mic_title("SnareTop"), "Snare top");
        assert_eq!(mic_title("OHLeft"), "Overhead left");
        assert_eq!(mic_title("KDrumInside"), "Kick inside");
        assert_eq!(mic_title("FTom2"), "Floor tom 2");
        assert_eq!(mic_title("AmbRight"), "Room right");
    }

    #[test]
    fn distances_map_both_ways_and_old_songs_load() {
        for kind in [MicKind::Close, MicKind::Overhead] {
            for d in [-1.0, -0.4, 0.0, 0.3, 1.0] {
                assert!((MicMix::distance_of(kind, MicMix::metres(kind, d)) - d).abs() < 1e-3);
            }
        }
        assert!((MicMix::metres(MicKind::Close, -1.0) - 0.02).abs() < 1e-4);
        assert!((MicMix::metres(MicKind::Close, 1.0) - 0.40).abs() < 1e-4);
        assert!((MicMix::metres(MicKind::Overhead, 1.0) - 2.0).abs() < 1e-3);
        // A mix saved before mics could be placed or the room sized.
        let mut was = KitMix::default();
        was.mics[0].level = -2.0;
        was.bus.room_m = 4.0;
        let mut v = serde_json::to_value(was).unwrap();
        for mic in v["mics"].as_array_mut().unwrap() {
            let mic = mic.as_object_mut().unwrap();
            assert!(mic.remove("distance").is_some() && mic.remove("position").is_some());
        }
        assert!(v["bus"].as_object_mut().unwrap().remove("room_size").is_some());
        let old: KitMix = serde_json::from_value(v).unwrap();
        assert_eq!(old.mics[0].level, -2.0);
        assert_eq!((old.mics[0].distance, old.mics[0].position), (0.0, 0.0));
        assert_eq!(old.bus.room_size, RoomSize::Own);
        assert_eq!(old.bus.room_m, 4.0);
    }
}

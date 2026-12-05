//! Stacks: everything a track's audio runs through before its fader (a guitar tone, tape, EQ
//! and compressor) as one thing with one owner. A track has its own; a group can have one
//! too, and then each of its audio tracks runs through the group's first and its own after.
//! Level, pan, the volume line and the reverb send are never part of a stack: they stay with
//! the track. A stack can be copied to another track or group, and saved under a name in the
//! album's `stacks/` folder ([`STACKS_DIR`]) so any song can start from it; a copy is its own
//! from then on.

use crate::tone::{Tone, file_stem};
use crate::{Compressor, Eq, Tape, Track};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Album folder for saved stacks.
pub const STACKS_DIR: &str = "stacks";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Stack {
    /// The guitar tone, for tracks recorded here. A group's tone is the tone of every such
    /// track in it: they have none of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tone: Option<Tone>,
    #[serde(default, skip_serializing_if = "Tape::is_unset")]
    pub tape: Tape,
    #[serde(default, skip_serializing_if = "Eq::is_unset")]
    pub eq: Eq,
    #[serde(default, skip_serializing_if = "comp_unset")]
    pub comp: Compressor,
}

fn comp_unset(c: &Compressor) -> bool {
    *c == Compressor::default()
}

impl Stack {
    /// The stack `t` has of its own.
    pub fn of(t: &Track) -> Stack {
        Stack { tone: if t.takes_a_tone() { t.tone.clone() } else { None }, tape: t.tape.clone(), eq: t.eq.clone(), comp: t.strip.comp }
    }

    /// Nothing set in it at all.
    pub fn is_unset(&self) -> bool {
        self.tone.is_none() && self.effects_unset()
    }

    /// No tape, EQ or compressor settings.
    pub fn effects_unset(&self) -> bool {
        self.tape.is_unset() && self.eq.is_unset() && comp_unset(&self.comp)
    }

    /// Whether any of its tape, EQ or compressor changes the sound.
    pub fn effects_active(&self) -> bool {
        self.tape.active() || self.eq.active() || self.comp.on
    }

    /// "Tone Name, tape, EQ, compressor": what is in it.
    pub fn summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(t) = &self.tone {
            parts.push(format!("tone {}", t.name));
        }
        if self.tape.active() {
            parts.push("tape".into());
        }
        if self.eq.active() {
            parts.push("EQ".into());
        }
        if self.comp.on {
            parts.push("compressor".into());
        }
        if parts.is_empty() { "empty".into() } else { parts.join(", ") }
    }

    /// What `own` (a track's own stack) doubles when it runs after this one (its group's):
    /// an error when it is the same stack again, else the things there are now two of.
    pub fn doubled(&self, own: &Stack) -> Result<Vec<&'static str>, &'static str> {
        if own.effects_active() && own.tape == self.tape && own.eq == self.eq && own.comp == self.comp {
            return Err("the same stack twice");
        }
        let mut out = Vec::new();
        if self.tape.active() && own.tape.active() {
            out.push("two tape machines");
        }
        if self.eq.active() && own.eq.active() && self.eq == own.eq {
            out.push("the same EQ twice");
        }
        if self.comp.on && own.comp.on && self.comp == own.comp {
            out.push("the same compressor twice");
        }
        Ok(out)
    }
}

impl Track {
    /// Whether the track has tape, EQ or compressor settings of its own.
    pub fn has_own_effects(&self) -> bool {
        !Stack::of(self).effects_unset()
    }

    /// Takes `s` as its own stack. The tone only where the track can have one and `s` has one.
    pub fn set_own_stack(&mut self, s: &Stack) {
        self.tape = s.tape.clone();
        self.eq = s.eq.clone();
        self.strip.comp = s.comp;
        if self.takes_a_tone() && s.tone.is_some() {
            self.tone = s.tone.clone();
        }
    }

    /// Removes its own tape, EQ and compressor (the tone stays).
    pub fn clear_own_effects(&mut self) {
        self.tape = Tape::default();
        self.eq = Eq::default();
        self.strip.comp = Compressor::default();
    }
}

/// A stack saved under a name in the album.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StackPreset {
    pub name: String,
    pub stack: Stack,
}

impl StackPreset {
    pub fn path_in(album: &Path, name: &str) -> PathBuf {
        album.join(STACKS_DIR).join(format!("{}.json", file_stem(name)))
    }

    pub fn load(path: &Path) -> Result<StackPreset, crate::Error> {
        let text = std::fs::read_to_string(path).map_err(|source| crate::Error::Io { path: path.into(), source })?;
        serde_json::from_str(&text).map_err(|source| crate::Error::Json { path: path.into(), source })
    }

    pub fn save(&self, album: &Path) -> Result<PathBuf, crate::Error> {
        let path = StackPreset::path_in(album, &self.name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| crate::Error::Io { path: dir.into(), source })?;
        }
        let text = serde_json::to_string_pretty(self).expect("stack serializes");
        std::fs::write(&path, text).map_err(|source| crate::Error::Io { path: path.clone(), source })?;
        Ok(path)
    }

    /// Every stack saved in `album`, sorted by name.
    pub fn list(album: &Path) -> Vec<StackPreset> {
        let mut out: Vec<StackPreset> = std::fs::read_dir(album.join(STACKS_DIR))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| StackPreset::load(&e.path()).ok())
            .collect();
        out.sort_by_key(|p| p.name.to_lowercase());
        out
    }

    /// The stack called `name` (any case), if saved.
    pub fn find(album: &Path, name: &str) -> Option<StackPreset> {
        StackPreset::list(album).into_iter().find(|p| p.name.eq_ignore_ascii_case(name.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_lists_and_finds() {
        let dir = std::env::temp_dir().join(format!("sf-stacks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let warm = Stack { tape: Tape { on: true, ..Default::default() }, ..Default::default() };
        StackPreset { name: "Warm".into(), stack: warm.clone() }.save(&dir).unwrap();
        StackPreset { name: "Bare".into(), stack: Stack::default() }.save(&dir).unwrap();
        let l = StackPreset::list(&dir);
        assert_eq!(l.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Bare", "Warm"]);
        assert_eq!(StackPreset::find(&dir, "warm").unwrap().stack, warm);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn says_what_a_track_doubles() {
        let tape = Tape { on: true, ..Default::default() };
        let group = Stack { tape: tape.clone(), ..Default::default() };
        assert_eq!(group.doubled(&Stack::default()), Ok(vec![]));
        assert!(group.doubled(&group).is_err());
        let own = Stack { tape, comp: Compressor { on: true, ..Default::default() }, ..Default::default() };
        assert_eq!(group.doubled(&own), Ok(vec!["two tape machines"]));
    }
}

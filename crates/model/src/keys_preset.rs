//! Keyboard presets: a keyboard track's synth, sound and the controls set on top, saved under
//! a name. Like kit profiles they belong to the album: each is a JSON file in the album's
//! `keys presets/` folder ([`KEYS_PRESETS_DIR`]), so any song's keyboard track can use one.
//! A track remembers the preset it last opened or saved ([`crate::Midi::profile`]); its own
//! copy of the settings is what plays, so turning a knob never rewrites the preset until it is
//! saved again.

use crate::KeysSynth;
use crate::tone::file_stem;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Album folder for keyboard presets.
pub const KEYS_PRESETS_DIR: &str = "keys presets";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeysPreset {
    pub name: String,
    pub synth: KeysSynth,
    /// The synth's own sound it starts from.
    pub sound: String,
    /// The controls moved from that sound, by id.
    #[serde(default)]
    pub set: BTreeMap<String, f32>,
}

impl KeysPreset {
    /// The file a preset called `name` is saved to in `album`.
    pub fn path_in(album: &Path, name: &str) -> PathBuf {
        album.join(KEYS_PRESETS_DIR).join(format!("{}.json", file_stem(name)))
    }

    pub fn load(path: &Path) -> Result<KeysPreset, crate::Error> {
        let text = std::fs::read_to_string(path).map_err(|source| crate::Error::Io { path: path.into(), source })?;
        serde_json::from_str(&text).map_err(|source| crate::Error::Json { path: path.into(), source })
    }

    pub fn save(&self, album: &Path) -> Result<PathBuf, crate::Error> {
        let path = KeysPreset::path_in(album, &self.name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| crate::Error::Io { path: dir.into(), source })?;
        }
        let text = serde_json::to_string_pretty(self).expect("keys preset serializes");
        std::fs::write(&path, text).map_err(|source| crate::Error::Io { path: path.clone(), source })?;
        Ok(path)
    }

    /// Every keyboard preset saved in `album`, sorted by name.
    pub fn list(album: &Path) -> Vec<KeysPreset> {
        let mut out: Vec<KeysPreset> = std::fs::read_dir(album.join(KEYS_PRESETS_DIR))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| KeysPreset::load(&e.path()).ok())
            .collect();
        out.sort_by_key(|p| p.name.to_lowercase());
        out
    }

    /// The preset called `name` (any case), if saved.
    pub fn find(album: &Path, name: &str) -> Option<KeysPreset> {
        KeysPreset::list(album).into_iter().find(|p| p.name.eq_ignore_ascii_case(name.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_lists_and_finds() {
        let dir = std::env::temp_dir().join(format!("af-keyspreset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = KeysPreset { name: "Soft glass".into(), synth: KeysSynth::Vitrum, sound: "Velvet Glass".into(), set: BTreeMap::from([("tape".to_string(), 0.6)]) };
        p.save(&dir).unwrap();
        KeysPreset { name: "Alto".into(), synth: KeysSynth::Organ, sound: String::new(), set: BTreeMap::new() }.save(&dir).unwrap();
        let all = KeysPreset::list(&dir);
        assert_eq!(all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Alto", "Soft glass"]);
        assert_eq!(KeysPreset::find(&dir, " soft GLASS "), Some(p));
        assert!(KeysPreset::find(&dir, "none").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

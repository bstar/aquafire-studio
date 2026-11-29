//! Kit profiles: a drum kit (which DrumGizmo kit file, so which version of it) and the
//! musician's mix of it, saved under a name. Like tones they belong to the album: each is a JSON
//! file in the album's `kit profiles/` folder ([`KIT_PROFILES_DIR`]), so any song's drum track
//! can use one. A drum track remembers the profile it last opened or saved
//! ([`crate::Midi::profile`]); its own copy of the mix is what plays, so changing the drums
//! never rewrites the profile until it is saved again.

use crate::KitMix;
use crate::tone::file_stem;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Album folder for kit profiles.
pub const KIT_PROFILES_DIR: &str = "kit profiles";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KitProfile {
    pub name: String,
    /// The drumkit XML file (it names the kit and its version).
    pub kit: PathBuf,
    #[serde(default)]
    pub mix: KitMix,
}

impl KitProfile {
    /// The file a profile called `name` is saved to in `album`.
    pub fn path_in(album: &Path, name: &str) -> PathBuf {
        album.join(KIT_PROFILES_DIR).join(format!("{}.json", file_stem(name)))
    }

    pub fn load(path: &Path) -> Result<KitProfile, crate::Error> {
        let text = std::fs::read_to_string(path).map_err(|source| crate::Error::Io { path: path.into(), source })?;
        serde_json::from_str(&text).map_err(|source| crate::Error::Json { path: path.into(), source })
    }

    pub fn save(&self, album: &Path) -> Result<PathBuf, crate::Error> {
        let path = KitProfile::path_in(album, &self.name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| crate::Error::Io { path: dir.into(), source })?;
        }
        let text = serde_json::to_string_pretty(self).expect("kit profile serializes");
        std::fs::write(&path, text).map_err(|source| crate::Error::Io { path: path.clone(), source })?;
        Ok(path)
    }

    /// Every kit profile saved in `album`, sorted by name.
    pub fn list(album: &Path) -> Vec<KitProfile> {
        let mut out: Vec<KitProfile> = std::fs::read_dir(album.join(KIT_PROFILES_DIR))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| KitProfile::load(&e.path()).ok())
            .collect();
        out.sort_by_key(|p| p.name.to_lowercase());
        out
    }

    /// The profile called `name` (any case), if saved.
    pub fn find(album: &Path, name: &str) -> Option<KitProfile> {
        KitProfile::list(album).into_iter().find(|p| p.name.eq_ignore_ascii_case(name.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_lists_and_finds() {
        let dir = std::env::temp_dir().join(format!("sf-kitprof-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut mix = KitMix::default();
        mix.bus.drive = -3.0;
        KitProfile { name: "Tight".into(), kit: "/k/Crocell_full.xml".into(), mix }.save(&dir).unwrap();
        KitProfile { name: "Arena".into(), kit: "/k/Crocell_small.xml".into(), mix: KitMix::default() }.save(&dir).unwrap();
        let l = KitProfile::list(&dir);
        assert_eq!(l.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Arena", "Tight"]);
        assert_eq!(KitProfile::find(&dir, "tight").unwrap().mix.bus.drive, -3.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

//! Patterns: a few bars of written drum notes saved under a name, to stamp into any song of
//! the album. Notes are kept in beats from the pattern's start, so a pattern lands on whatever
//! tempo the song has; the track's feel is applied when it plays, never stored here. Each is a
//! JSON file in the album's `patterns/` folder ([`PATTERNS_DIR`]).

use crate::Note;
use crate::tone::file_stem;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Album folder for patterns.
pub const PATTERNS_DIR: &str = "patterns";

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PatternNote {
    /// Beats from the pattern's start.
    pub beat: f64,
    pub key: u8,
    pub vel: u8,
    #[serde(default, skip_serializing_if = "crate::is_zero")]
    pub nudge_ms: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    pub name: String,
    /// Length in bars.
    pub bars: u32,
    pub beats_per_bar: u32,
    pub notes: Vec<PatternNote>,
}

impl Pattern {
    /// The notes written in `bars` bars from `from_s`, as a pattern.
    pub fn take(name: &str, notes: &[Note], from_s: f64, bars: u32, beats_per_bar: u32, beat_s: f64) -> Pattern {
        let len = bars as f64 * beats_per_bar as f64;
        let notes = notes
            .iter()
            .map(|n| (n, (n.t_s - from_s) / beat_s))
            .filter(|(_, b)| *b > -1e-6 && *b < len - 1e-6)
            // Rounded so a pattern does not carry the song's float dust (1/960 of a beat).
            .map(|(n, b)| PatternNote { beat: (b.max(0.0) * 960.0).round() / 960.0, key: n.key, vel: n.vel, nudge_ms: n.nudge_ms })
            .collect();
        Pattern { name: name.trim().to_string(), bars: bars.max(1), beats_per_bar, notes }
    }

    pub fn beats(&self) -> f64 {
        self.bars as f64 * self.beats_per_bar as f64
    }

    /// The pattern's notes `times` over from `at_s`, for a song with this beat length.
    pub fn stamp(&self, at_s: f64, times: u32, beat_s: f64) -> Vec<Note> {
        (0..times.max(1))
            .flat_map(|k| {
                let t0 = at_s + k as f64 * self.beats() * beat_s;
                self.notes.iter().map(move |n| Note { t_s: t0 + n.beat * beat_s, key: n.key, vel: n.vel, len_s: 0.0, nudge_ms: n.nudge_ms })
            })
            .collect()
    }

    pub fn path_in(album: &Path, name: &str) -> PathBuf {
        album.join(PATTERNS_DIR).join(format!("{}.json", file_stem(name)))
    }

    pub fn load(path: &Path) -> Result<Pattern, crate::Error> {
        let text = std::fs::read_to_string(path).map_err(|source| crate::Error::Io { path: path.into(), source })?;
        serde_json::from_str(&text).map_err(|source| crate::Error::Json { path: path.into(), source })
    }

    pub fn save(&self, album: &Path) -> Result<PathBuf, crate::Error> {
        let path = Pattern::path_in(album, &self.name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| crate::Error::Io { path: dir.into(), source })?;
        }
        let text = serde_json::to_string_pretty(self).expect("pattern serializes");
        std::fs::write(&path, text).map_err(|source| crate::Error::Io { path: path.clone(), source })?;
        Ok(path)
    }

    /// Every pattern saved in `album`, sorted by name.
    pub fn list(album: &Path) -> Vec<Pattern> {
        let mut out: Vec<Pattern> = std::fs::read_dir(album.join(PATTERNS_DIR))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| Pattern::load(&e.path()).ok())
            .collect();
        out.sort_by_key(|p| p.name.to_lowercase());
        out
    }

    pub fn find(album: &Path, name: &str) -> Option<Pattern> {
        Pattern::list(album).into_iter().find(|p| p.name.eq_ignore_ascii_case(name.trim()))
    }

    /// Removes the saved pattern called `name`. False if there was none.
    pub fn delete(album: &Path, name: &str) -> bool {
        Pattern::find(album, name).is_some_and(|p| std::fs::remove_file(Pattern::path_in(album, &p.name)).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_is_taken_saved_and_stamped_on_the_bar_lines() {
        let dir = std::env::temp_dir().join(format!("sf-pattern-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (bar1, beat) = (0.25, 0.5);
        let note = |b: f64, key| Note { t_s: bar1 + b * beat, key, vel: 100, len_s: 0.0, nudge_ms: 0.0 };
        // Bar 2 (beats 4..8) holds a kick on 1 and a snare on 3; bar 3 starts with a crash.
        let song = [note(0.0, 49), note(4.0, 36), note(6.0, 38), note(8.0, 49)];
        let p = Pattern::take(" Backbeat ", &song, bar1 + 4.0 * beat, 1, 4, beat);
        assert_eq!(p.name, "Backbeat");
        assert_eq!(p.notes.iter().map(|n| (n.beat, n.key)).collect::<Vec<_>>(), [(0.0, 36), (2.0, 38)]);
        p.save(&dir).unwrap();
        let back = Pattern::find(&dir, "backbeat").unwrap();
        assert_eq!(back, p);
        // Four times from bar 5, at another tempo.
        let out = back.stamp(10.0, 4, 0.4);
        assert_eq!(out.len(), 8);
        for (k, pair) in out.chunks(2).enumerate() {
            assert!((pair[0].t_s - (10.0 + k as f64 * 4.0 * 0.4)).abs() < 1e-9);
            assert!((pair[1].t_s - pair[0].t_s - 2.0 * 0.4).abs() < 1e-9);
        }
        assert!(Pattern::delete(&dir, "Backbeat"));
        assert!(Pattern::list(&dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

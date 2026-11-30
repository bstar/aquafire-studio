//! Albums: the songs in the library, grouped and put in order.
//!
//! Every song is a folder in the library folder (`~/Music/Aquafire Studio/<song>/`); which album a
//! song is on, and where, is kept in `albums.json` beside them. Nothing is moved on disk when
//! a song changes album, so tones, kits and caches keep working.
//!
//! ```text
//! { "albums": [ { "name": "My Album", "songs": ["First Song", "Second Song"] } ] }
//! ```

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE: &str = "albums.json";

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Album {
    pub name: String,
    /// Song folder names, in album order.
    #[serde(default)]
    pub songs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Library {
    #[serde(default)]
    pub albums: Vec<Album>,
}

/// What the song list shows of a song, read from its file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SongInfo {
    pub bpm: f64,
    pub length_s: f64,
    pub tracks: usize,
}

fn same(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

impl Library {
    /// The albums as saved, brought in line with the folders on disk: a song folder no album
    /// lists joins the first album (named after the library folder when there is none yet),
    /// a listed song whose folder is gone is left out. Nothing is written.
    pub fn load(root: &Path) -> Library {
        let mut lib: Library = std::fs::read(root.join(FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let on_disk: Vec<String> = crate::album_songs(root).iter().filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string)).collect();
        let mut seen = std::collections::BTreeSet::new();
        for a in &mut lib.albums {
            a.songs.retain(|s| on_disk.contains(s) && seen.insert(s.clone()));
        }
        if lib.albums.is_empty() {
            let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("Album").to_string();
            lib.albums.push(Album { name, songs: Vec::new() });
        }
        for s in on_disk {
            if !seen.contains(&s) {
                lib.albums[0].songs.push(s);
            }
        }
        lib
    }

    pub fn save(&self, root: &Path) -> Result<(), String> {
        let p = root.join(FILE);
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = root.join(format!("{FILE}.tmp"));
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &p)).map_err(|e| format!("{}: {e}", p.display()))
    }

    /// An album by name (any case), or by its number in the list (1-based).
    pub fn find(&self, name: &str) -> Result<usize, String> {
        let n = name.trim();
        if let Some(i) = self.albums.iter().position(|a| same(&a.name, n)) {
            return Ok(i);
        }
        if let Ok(i) = n.parse::<usize>() {
            if (1..=self.albums.len()).contains(&i) {
                return Ok(i - 1);
            }
        }
        let low = n.to_lowercase();
        let hits: Vec<usize> = self.albums.iter().enumerate().filter(|(_, a)| !low.is_empty() && a.name.to_lowercase().contains(&low)).map(|(i, _)| i).collect();
        match hits[..] {
            [i] => Ok(i),
            _ => Err(format!("no album named \"{n}\" (albums: {})", self.albums.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "))),
        }
    }

    /// A song's folder name from what was said: the exact name, any case, or the only song
    /// whose name holds the words.
    pub fn song(&self, name: &str) -> Result<String, String> {
        let n = name.trim();
        let all = || self.albums.iter().flat_map(|a| a.songs.iter());
        if let Some(s) = all().find(|s| same(s, n)) {
            return Ok(s.clone());
        }
        let low = n.to_lowercase();
        let hits: Vec<&String> = all().filter(|s| !low.is_empty() && s.to_lowercase().contains(&low)).collect();
        match hits[..] {
            [s] => Ok(s.clone()),
            [] => Err(format!("no song named \"{n}\" in the library")),
            _ => Err(format!("\"{n}\" could be {}", hits.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" or "))),
        }
    }

    /// Where a song is: (album, place in it).
    pub fn place(&self, song: &str) -> Option<(usize, usize)> {
        self.albums.iter().enumerate().find_map(|(i, a)| a.songs.iter().position(|s| s == song).map(|j| (i, j)))
    }

    pub fn album_of(&self, song: &str) -> Option<&Album> {
        self.place(song).map(|(i, _)| &self.albums[i])
    }

    /// The song after (`step` 1) or before (−1) this one on its album; none at either end.
    pub fn neighbour(&self, song: &str, step: i32) -> Option<String> {
        let (i, j) = self.place(song)?;
        let k = j as i64 + step as i64;
        (k >= 0).then(|| self.albums[i].songs.get(k as usize).cloned()).flatten()
    }

    pub fn new_album(&mut self, name: &str) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("an album needs a name".into());
        }
        if self.albums.iter().any(|a| same(&a.name, name)) {
            return Err(format!("there is already an album named \"{name}\""));
        }
        self.albums.push(Album { name: name.to_string(), songs: Vec::new() });
        Ok(name.to_string())
    }

    pub fn rename_album(&mut self, album: &str, name: &str) -> Result<(String, String), String> {
        let i = self.find(album)?;
        let name = name.trim();
        if name.is_empty() {
            return Err("an album needs a name".into());
        }
        if self.albums.iter().enumerate().any(|(j, a)| j != i && same(&a.name, name)) {
            return Err(format!("there is already an album named \"{name}\""));
        }
        let old = std::mem::replace(&mut self.albums[i].name, name.to_string());
        Ok((old, name.to_string()))
    }

    /// Removes an album that holds no songs (songs are never deleted from here).
    pub fn delete_album(&mut self, album: &str) -> Result<String, String> {
        let i = self.find(album)?;
        if !self.albums[i].songs.is_empty() {
            return Err(format!("\"{}\" still holds {} song(s): move them to another album first", self.albums[i].name, self.albums[i].songs.len()));
        }
        if self.albums.len() == 1 {
            return Err("the last album stays".into());
        }
        Ok(self.albums.remove(i).name)
    }

    /// Puts a song on an album (its own when none is given) at a place (1-based; the end when
    /// none is given). Returns the album's name and the song's new number.
    pub fn move_song(&mut self, song: &str, album: Option<&str>, position: Option<usize>) -> Result<(String, usize), String> {
        let song = self.song(song)?;
        let (from, at) = self.place(&song).ok_or("the song is on no album")?;
        let to = match album {
            Some(a) => self.find(a)?,
            None => from,
        };
        self.albums[from].songs.remove(at);
        let n = self.albums[to].songs.len();
        let k = position.map(|p| p.clamp(1, n + 1) - 1).unwrap_or(n);
        self.albums[to].songs.insert(k, song);
        Ok((self.albums[to].name.clone(), k + 1))
    }

    /// A newly imported song joins an album (the first when none is given), at the end.
    pub fn add_song(&mut self, song: &str, album: Option<&str>) -> Result<String, String> {
        let to = match album {
            Some(a) => self.find(a)?,
            None => 0,
        };
        for a in &mut self.albums {
            a.songs.retain(|s| s != song);
        }
        if self.albums.is_empty() {
            self.albums.push(Album { name: "Album".into(), songs: Vec::new() });
        }
        self.albums[to].songs.push(song.to_string());
        Ok(self.albums[to].name.clone())
    }

    /// Every song folder, album by album, in order.
    pub fn folders(&self, root: &Path) -> Vec<PathBuf> {
        self.albums.iter().flat_map(|a| a.songs.iter().map(|s| root.join(s))).collect()
    }
}

/// Tempo, length and track count of a song, read from its file.
pub fn song_info(root: &Path, song: &str) -> Option<SongInfo> {
    #[derive(Deserialize)]
    struct Part {
        #[serde(default)]
        bpm: f64,
        #[serde(default)]
        length_s: f64,
        #[serde(default)]
        tracks: Vec<serde::de::IgnoredAny>,
    }
    let b = std::fs::read(root.join(song).join(aquafire_studio_model::SONG_FILE)).ok()?;
    let p: Part = serde_json::from_slice(&b).ok()?;
    Some(SongInfo { bpm: p.bpm, length_s: p.length_s, tracks: p.tracks.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-albums-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn song(root: &Path, name: &str) {
        let d = root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(aquafire_studio_model::SONG_FILE), r#"{"bpm":121.0,"length_s":200.5,"tracks":[{},{}]}"#).unwrap();
    }

    #[test]
    fn songs_on_disk_join_the_first_album_and_the_order_is_kept() {
        let root = scratch("order").join("My Album");
        for n in ["B Song", "A Song", "C Song"] {
            song(&root, n);
        }
        std::fs::create_dir_all(root.join("tones")).unwrap();
        let mut lib = Library::load(&root);
        assert_eq!(lib.albums.len(), 1);
        assert_eq!(lib.albums[0].name, "My Album");
        assert_eq!(lib.albums[0].songs, ["A Song", "B Song", "C Song"]);
        assert!(!root.join(FILE).exists(), "loading writes nothing");

        lib.new_album("Second").unwrap();
        assert!(lib.new_album("second").is_err());
        assert_eq!(lib.move_song("c song", Some("Second"), None).unwrap(), ("Second".into(), 1));
        assert_eq!(lib.move_song("B", Some("second"), Some(1)).unwrap(), ("Second".into(), 1));
        lib.save(&root).unwrap();

        // A song imported later joins the first album; a deleted folder drops out.
        song(&root, "D Song");
        std::fs::remove_dir_all(root.join("C Song")).unwrap();
        let lib = Library::load(&root);
        assert_eq!(lib.albums[0].songs, ["A Song", "D Song"]);
        assert_eq!(lib.albums[1].songs, ["B Song"]);
        assert_eq!(lib.album_of("B Song").unwrap().name, "Second");
        assert_eq!(lib.neighbour("A Song", 1).as_deref(), Some("D Song"));
        assert_eq!(lib.neighbour("A Song", -1), None);
        assert_eq!(lib.neighbour("D Song", 1), None);
        assert_eq!(lib.folders(&root), [root.join("A Song"), root.join("D Song"), root.join("B Song")]);
        assert_eq!(song_info(&root, "A Song"), Some(SongInfo { bpm: 121.0, length_s: 200.5, tracks: 2 }));
    }

    #[test]
    fn albums_are_renamed_and_only_empty_ones_removed() {
        let root = scratch("rename").join("Lib");
        song(&root, "One");
        let mut lib = Library::load(&root);
        lib.new_album("Two").unwrap();
        assert!(lib.delete_album("Lib").is_err(), "it holds a song");
        assert_eq!(lib.rename_album("lib", "First").unwrap(), ("Lib".into(), "First".into()));
        assert!(lib.rename_album("Two", "first").is_err());
        assert_eq!(lib.delete_album("Two").unwrap(), "Two");
        assert!(lib.delete_album("First").is_err());
        assert!(lib.song("nope").is_err());
        assert_eq!(lib.find("1").unwrap(), 0);
    }
}

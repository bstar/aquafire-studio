//! Starred captures and IRs: one list for the whole album, in `<album>/starred.json`.
//!
//! Entries are album-relative paths as the Tone library shows them (`amps/Mesa Mark V/…nam`,
//! `cabs/…wav`). A starred file that is later moved or renamed simply stops being starred.

use std::collections::BTreeSet;
use std::path::Path;

pub const FILE: &str = "starred.json";

pub fn load(album: &Path) -> BTreeSet<String> {
    std::fs::read(album.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("starred").and_then(|s| s.as_array()).cloned())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

pub fn save(album: &Path, stars: &BTreeSet<String>) -> Result<(), String> {
    std::fs::create_dir_all(album).map_err(|e| format!("{}: {e}", album.display()))?;
    let body = serde_json::to_string_pretty(&serde_json::json!({ "starred": stars })).map_err(|e| e.to_string())?;
    let p = album.join(FILE);
    let tmp = album.join(format!(".{FILE}.part"));
    std::fs::write(&tmp, body).and_then(|_| std::fs::rename(&tmp, &p)).map_err(|e| format!("{}: {e}", p.display()))
}

/// Stars `key` if it isn't, unstars it if it is, and saves. Returns whether it's starred now.
pub fn toggle(album: &Path, stars: &mut BTreeSet<String>, key: &str) -> Result<bool, String> {
    let on = if stars.remove(key) { false } else { stars.insert(key.to_string()) };
    save(album, stars)?;
    Ok(on)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = std::env::temp_dir().join(format!("aquafire-studio-stars-{}", std::process::id()));
        let mut s = load(&dir);
        assert!(s.is_empty());
        assert!(toggle(&dir, &mut s, "amps/Mesa Mark V/a.nam").unwrap());
        assert!(toggle(&dir, &mut s, "cabs/x.wav").unwrap());
        assert!(!toggle(&dir, &mut s, "cabs/x.wav").unwrap());
        assert_eq!(load(&dir).into_iter().collect::<Vec<_>>(), ["amps/Mesa Mark V/a.nam"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

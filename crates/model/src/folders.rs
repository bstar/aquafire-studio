//! Where this musician keeps things. Nothing about one person's library is built in: the
//! folders are read from two one-line files in `~/.config/starfire/`, `library` (songs, kits,
//! amps, profiles, notes) and `stems` (the stem zips to import), each holding a path.
//! Without them the library is `~/Music/STARFIRE` and the stems `~/Music/STARFIRE/stems`.

use std::path::PathBuf;
use std::sync::OnceLock;

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config")).join("starfire")
}

/// The path written in config file `name`, `~` allowed; `None` when there is no such file.
fn written(name: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(config_dir().join(name)).ok()?;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(match line.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(line),
    })
}

/// The library folder: one folder per song, plus kits, amps, profiles and notes.
pub fn library() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| written("library").unwrap_or_else(|| home().join("Music").join("STARFIRE"))).clone()
}

/// The folder the stem zips are looked for in.
pub fn stems() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| written("stems").unwrap_or_else(|| library().join("stems"))).clone()
}

//! Where this musician keeps things. Nothing about one person's library is built in: the
//! folders are read from two one-line files in `~/.config/aquafire-studio/`, `library` (songs, kits,
//! amps, profiles, notes) and `stems` (the stem zips to import), each holding a path.
//! Without them the library is `~/Music/Aquafire Studio` and the stems `~/Music/Aquafire Studio/stems`.

use std::path::PathBuf;
use std::sync::OnceLock;

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// Where the app's own settings are (`~/.config/aquafire-studio`).
pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config")).join("aquafire-studio")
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
    DIR.get_or_init(|| written("library").unwrap_or_else(|| home().join("Music").join("Aquafire Studio"))).clone()
}

/// The folder the stem zips are looked for in.
pub fn stems() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| written("stems").unwrap_or_else(|| library().join("stems"))).clone()
}

/// The app's name before it was renamed; its folders and song files are taken over once.
const OLD_NAME: &str = "starfire";

/// True while the app under its old name is still running (its control socket answers).
pub fn old_app_running() -> bool {
    let sock = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join(OLD_NAME).join("control.sock");
    std::os::unix::net::UnixStream::connect(sock).is_ok()
}

/// Takes over what the app kept under its old name: the settings, state and cache folders
/// (moved when the new one doesn't exist yet) and every song file in the library (renamed
/// in place). Returns what it did, for the log. Run once at start, before anything is read.
pub fn take_over_old_name() -> Vec<String> {
    let mut done = Vec::new();
    let xdg = |var: &str, fallback: &str| std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| home().join(fallback));
    for base in [xdg("XDG_CONFIG_HOME", ".config"), xdg("XDG_STATE_HOME", ".local/state"), xdg("XDG_CACHE_HOME", ".cache")] {
        let (old, new) = (base.join(OLD_NAME), base.join("aquafire-studio"));
        if old.is_dir() && !new.exists() && std::fs::rename(&old, &new).is_ok() {
            done.push(format!("{} → {}", old.display(), new.display()));
        }
    }
    let old_file = format!("song.{OLD_NAME}.json");
    let mut songs = 0;
    let mut dirs = vec![(library(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        let (old, new) = (dir.join(&old_file), dir.join(crate::SONG_FILE));
        if old.is_file() {
            if !new.exists() && std::fs::rename(&old, &new).is_ok() {
                songs += 1;
            }
            continue;
        }
        if depth < 2 {
            dirs.extend(std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).map(|p| (p, depth + 1)));
        }
    }
    if songs > 0 {
        done.push(format!("{songs} song files renamed to {}", crate::SONG_FILE));
    }
    done
}

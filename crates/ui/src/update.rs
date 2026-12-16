//! Restarting into a new build by itself.
//!
//! The release binary is rebuilt in place (`cargo build --release`). Aquafire Studio notices the file
//! change, waits until the build has finished writing and nothing is going on (not playing, no job
//! or assistant turn running, no hand on the mouse or keyboard for a few seconds), writes what it
//! needs to carry over (playhead, loop, mode, undo history, the chat box) to a resume file, and
//! `exec`s the new binary in its own process. Same PID, same environment (the Nix shell, the
//! realtime limits), same terminal. The audio profile is left in Pro Audio; the new process keeps
//! it and still restores the original profile when it finally quits. The window is moved back to
//! the Hyprland workspace it was on.

use serde::{Deserialize, Serialize};
use aquafire_studio_engine::SavedChange;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// How long the new binary must stay unchanged before it counts as finished.
const SETTLE: Duration = Duration::from_millis(1500);
/// How long without input before restarting under the musician's hands.
pub const IDLE: Duration = Duration::from_secs(3);

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Resume {
    pub song: Option<PathBuf>,
    pub play_s: f64,
    pub loop_bars: Option<(f64, f64)>,
    pub mode: usize,
    pub chat_input: String,
    pub history: Vec<SavedChange>,
    /// Hyprland workspace the window was on.
    pub workspace: Option<String>,
    /// When the restart happened (for the "Updated" notice).
    pub at_unix: u64,
    /// The picked track, and whether the Kit view was open on it (and its picked drum).
    #[serde(default)]
    pub selected_track: Option<u32>,
    #[serde(default)]
    pub kit_view: bool,
    #[serde(default)]
    pub kit_part: usize,
    /// The drum track whose notes were being edited.
    #[serde(default)]
    pub drum_editor: Option<u32>,
    /// The guitar track whose tab was showing.
    #[serde(default)]
    pub tab_view: Option<u32>,
    /// The track the pitch editor was open on.
    #[serde(default)]
    pub pitch_view: Option<u32>,
    /// The pitch editor's own repeat (bar numbers).
    #[serde(default)]
    pub pitch_range: Option<(f64, f64)>,
}

fn resume_path() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".local/state"))
        .join("aquafire-studio")
        .join("resume.json")
}

/// The resume file left by the restart that started this process, if any (read once, then removed).
pub fn take_resume() -> Option<Resume> {
    std::env::var_os("AQUAFIRE_STUDIO_RESUMED")?;
    let p = resume_path();
    let r = std::fs::read_to_string(&p).ok().and_then(|s| serde_json::from_str(&s).ok());
    let _ = std::fs::remove_file(&p);
    // SAFETY: called on the UI thread at start-up, before anything else reads it.
    unsafe { std::env::remove_var("AQUAFIRE_STUDIO_RESUMED") };
    r
}

pub struct Watcher {
    exe: PathBuf,
    started: Option<SystemTime>,
    checked: Instant,
    /// The new build's modification time and when it was first seen.
    seen: Option<(SystemTime, Instant)>,
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).ok().filter(|m| m.len() > 0).and_then(|m| m.modified().ok())
}

impl Watcher {
    pub fn new(exe: PathBuf) -> Watcher {
        Watcher { started: mtime(&exe), exe, checked: Instant::now(), seen: None }
    }

    /// True once a new build has been sitting there, unchanged, long enough to be complete.
    /// Cheap: looks at the file at most once a second.
    pub fn ready(&mut self) -> bool {
        if self.checked.elapsed() < Duration::from_secs(1) {
            return self.seen.is_some_and(|(_, at)| at.elapsed() >= SETTLE);
        }
        self.checked = Instant::now();
        let now = mtime(&self.exe);
        if now.is_none() || now == self.started {
            self.seen = None;
            return false;
        }
        match self.seen {
            Some((m, _)) if Some(m) == now => {}
            _ => self.seen = Some((now.unwrap(), Instant::now())),
        }
        self.seen.is_some_and(|(_, at)| at.elapsed() >= SETTLE)
    }

    pub fn pending(&self) -> bool {
        self.seen.is_some()
    }

    /// Writes the resume file and replaces this process with the new build. Returns only if
    /// that failed.
    pub fn restart(&self, mut r: Resume) -> String {
        use std::os::unix::process::CommandExt;
        r.workspace = hypr_workspace();
        r.at_unix = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let p = resume_path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Err(e) = std::fs::write(&p, serde_json::to_string(&r).unwrap_or_default()) {
            return format!("could not write {}: {e}", p.display());
        }
        log::info!("new build at {}; restarting into it", self.exe.display());
        let err = std::process::Command::new(&self.exe).args(std::env::args_os().skip(1)).env("AQUAFIRE_STUDIO_RESUMED", "1").exec();
        let _ = std::fs::remove_file(&p);
        format!("could not start the new build: {err}")
    }
}

/// The Hyprland workspace this process's window is on.
fn hypr_workspace() -> Option<String> {
    let out = std::process::Command::new("hyprctl").args(["clients", "-j"]).output().ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let pid = std::process::id() as u64;
    v.as_array()?
        .iter()
        .find(|c| c["pid"].as_u64() == Some(pid))
        .and_then(|c| match c["workspace"]["id"].as_i64() {
            // Numbered workspaces by number; special ones ("special:scratch") by name.
            Some(id) if id > 0 => Some(id.to_string()),
            _ => c["workspace"]["name"].as_str().map(str::to_string),
        })
}

/// Moves this process's window back to `ws` once it exists (on a worker thread).
pub fn return_to_workspace(ws: String) {
    std::thread::spawn(move || {
        let pid = std::process::id();
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(250));
            if hypr_workspace().is_some() {
                let _ = std::process::Command::new("hyprctl")
                    .args(["dispatch", "movetoworkspacesilent", &format!("{ws},pid:{pid}")])
                    .output();
                return;
            }
        }
    });
}

//! The assistant.
//!
//! Aquafire Studio never holds an API key. It runs the `claude` CLI that is already logged in to the
//! user's subscription, headless and with no tools:
//!
//! ```text
//! claude -p --output-format json --tools "" --no-session-persistence \
//!        --system-prompt … --json-schema … "<request + song state>"
//! ```
//!
//! The reply is a JSON object `{ "say": "…", "commands": [ {"cmd": …}, … ] }`. The commands are
//! the same [`aquafire_studio_engine::Command`]s the buttons use; the app runs them as `Who::Ai`, so
//! every change shows in Recent changes and can be undone. Commands that don't parse are
//! reported back instead of being guessed at.

pub mod chat;

use serde::{Deserialize, Serialize};
use aquafire_studio_engine::{Command, Summary};
use std::process::Command as Proc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backend {
    Claude,
    Codex,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub backend: Backend,
    /// Model alias passed to the CLI; `None` uses the CLI's default.
    pub model: Option<String>,
    pub timeout: Duration,
}

/// The models the assistant can run on: (id passed to the CLI, name shown, what it is for).
/// The first is the default.
pub const MODELS: &[(&str, &str, &str)] = &[
    ("claude-fable-5-2", "Fable 5.2", "The most capable: best for long jobs with many steps, such as turning a drum stem into a drum part"),
    ("claude-opus-5-5", "Opus 5.5", "Very capable; a little quicker than Fable"),
    ("claude-sonnet-5-5", "Sonnet 5.5", "Quick: fine for simple edits"),
    ("claude-haiku-5-5", "Haiku 5.5", "The quickest: one-line requests"),
];

/// The id of a model from what was said: its id, its name, or a word of either ("opus").
pub fn model_id(said: &str) -> Option<&'static str> {
    let s = said.trim().to_lowercase();
    MODELS.iter().find(|m| m.0 == s || m.1.to_lowercase() == s).or_else(|| MODELS.iter().find(|m| !s.is_empty() && m.0.contains(&s))).map(|m| m.0)
}

/// The name shown for a model id.
pub fn model_name(id: &str) -> &str {
    MODELS.iter().find(|m| m.0 == id).map(|m| m.1).unwrap_or(id)
}

impl Default for Settings {
    fn default() -> Self {
        Settings { backend: Backend::Claude, model: Some(MODELS[0].0.into()), timeout: Duration::from_secs(120) }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not run {0}: {1}")]
    Spawn(&'static str, std::io::Error),
    #[error("{0} took longer than {1:?}")]
    Timeout(&'static str, Duration),
    #[error("{0} failed: {1}")]
    Failed(&'static str, String),
    #[error("{0} sent an answer Aquafire Studio could not read: {1}")]
    BadReply(&'static str, String),
}

/// What the assistant gets besides the request.
#[derive(Debug, Clone, Serialize)]
pub struct Context {
    pub summary: Option<Summary>,
    /// Stem zips that can be imported: (song title, path).
    pub zips: Vec<(String, String)>,
    /// Songs already in the album: (name, folder).
    pub album_songs: Vec<(String, String)>,
    /// Current mode tab.
    pub mode: String,
}

#[derive(Debug, Clone)]
pub struct Reply {
    pub say: String,
    pub commands: Vec<Command>,
    /// Commands the assistant sent that Aquafire Studio does not understand (with the reason).
    pub rejected: Vec<String>,
    pub elapsed: Duration,
}

const ONE_SHOT: &str = r#"You are the producer inside Aquafire Studio (the app calls you that; you are its assistant and you also judge performances: see "Grading a performance" in the playbook), a small Linux DAW one musician uses to record albums. Songs start as generated stems (drums, bass, guitar, keys, synth, vocals) that the musician replaces part by part.

You change the song ONLY by returning commands; the app runs them exactly as if the musician pressed the buttons, and every one can be undone. Keep "say" to one or two plain sentences: what you did, or what you need. If the request is unclear or impossible, return no commands and say why.

{REFERENCE}"#;

/// The one-shot system prompt (Codex): the intro and the command reference.
fn system() -> String {
    ONE_SHOT.replace("{REFERENCE}", aquafire_studio_control::REFERENCE)
}

fn schema() -> String {
    serde_json::json!({
        "type": "object",
        "properties": {
            "say": { "type": "string" },
            "commands": { "type": "array", "items": { "type": "object", "properties": { "cmd": { "type": "string" } }, "required": ["cmd"] } }
        },
        "required": ["say", "commands"]
    })
    .to_string()
}

fn prompt(request: &str, ctx: &Context) -> String {
    format!(
        "Request from the musician: {request}\n\nCurrent state (JSON):\n{}",
        serde_json::to_string_pretty(ctx).unwrap_or_default()
    )
}

/// Sends one request and waits for the reply (call from a worker thread, not the UI thread).
pub fn ask(settings: &Settings, request: &str, ctx: &Context) -> Result<Reply, Error> {
    let started = Instant::now();
    let raw = match settings.backend {
        Backend::Claude => run_claude(settings, request, ctx)?,
        Backend::Codex => run_codex(settings, request, ctx)?,
    };
    let name = match settings.backend {
        Backend::Claude => "claude",
        Backend::Codex => "codex",
    };
    let say = raw.get("say").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut commands = Vec::new();
    let mut rejected = Vec::new();
    for c in raw.get("commands").and_then(|v| v.as_array()).cloned().unwrap_or_default() {
        match serde_json::from_value::<Command>(c.clone()) {
            Ok(cmd) => commands.push(cmd),
            Err(e) => rejected.push(format!("{c} ({e})")),
        }
    }
    if say.is_empty() && commands.is_empty() && rejected.is_empty() {
        return Err(Error::BadReply(name, raw.to_string()));
    }
    Ok(Reply { say, commands, rejected, elapsed: started.elapsed() })
}

fn wait_output(name: &'static str, mut cmd: Proc, timeout: Duration) -> Result<std::process::Output, Error> {
    use std::process::Stdio;
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| Error::Spawn(name, e))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().map_err(|e| Error::Spawn(name, e)),
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                return Err(Error::Timeout(name, timeout));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(Error::Spawn(name, e)),
        }
    }
}

fn run_claude(settings: &Settings, request: &str, ctx: &Context) -> Result<serde_json::Value, Error> {
    let mut cmd = Proc::new("claude");
    cmd.args(["-p", "--output-format", "json", "--tools", "", "--no-session-persistence", "--system-prompt"]).arg(system()).arg("--json-schema").arg(schema());
    if let Some(m) = &settings.model {
        cmd.args(["--model", m]);
    }
    // Run outside any project so no CLAUDE.md or project settings leak in.
    cmd.current_dir(std::env::temp_dir());
    cmd.arg(prompt(request, ctx));
    let out = wait_output("claude", cmd, settings.timeout)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).map_err(|_| {
        let err = String::from_utf8_lossy(&out.stderr);
        Error::Failed("claude", if err.trim().is_empty() { stdout.chars().take(300).collect() } else { err.chars().take(300).collect() })
    })?;
    if v.get("is_error").and_then(|b| b.as_bool()).unwrap_or(false) {
        return Err(Error::Failed("claude", v.get("result").and_then(|r| r.as_str()).unwrap_or("error").to_string()));
    }
    if let Some(so) = v.get("structured_output").filter(|s| s.is_object()) {
        return Ok(so.clone());
    }
    // Older CLIs put the JSON text in "result".
    let text = v.get("result").and_then(|r| r.as_str()).unwrap_or("");
    serde_json::from_str(text).map_err(|_| Error::BadReply("claude", text.chars().take(300).collect()))
}

fn run_codex(settings: &Settings, request: &str, ctx: &Context) -> Result<serde_json::Value, Error> {
    let dir = std::env::temp_dir().join(format!("aquafire-studio-codex-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let schema_path = dir.join("schema.json");
    let out_path = dir.join("reply.json");
    let mut strict = serde_json::from_str::<serde_json::Value>(&schema()).unwrap_or_default();
    strict["additionalProperties"] = serde_json::Value::Bool(false);
    std::fs::write(&schema_path, strict.to_string()).map_err(|e| Error::Spawn("codex", e))?;
    let mut cmd = Proc::new("codex");
    cmd.args(["exec", "--skip-git-repo-check", "--sandbox", "read-only", "--output-schema"]).arg(&schema_path).arg("-o").arg(&out_path);
    if let Some(m) = settings.model.as_ref().filter(|m| !m.starts_with("claude")) {
        cmd.args(["-m", m]);
    }
    cmd.current_dir(&dir);
    cmd.arg(format!("{}\n\n{}", system(), prompt(request, ctx)));
    let out = wait_output("codex", cmd, settings.timeout)?;
    if !out.status.success() {
        return Err(Error::Failed("codex", String::from_utf8_lossy(&out.stderr).chars().take(300).collect()));
    }
    let text = std::fs::read_to_string(&out_path).map_err(|e| Error::Spawn("codex", e))?;
    serde_json::from_str(text.trim()).map_err(|_| Error::BadReply("codex", text.chars().take(300).collect()))
}


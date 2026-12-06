//! The assistant as a conversation that uses Aquafire Studio's tools.
//!
//! Each turn runs the `claude` CLI headless with Aquafire Studio's MCP server attached and nothing
//! else (no built-in tools, no other MCP servers), streaming what happens:
//!
//! ```text
//! claude -p --output-format stream-json --verbose --include-partial-messages \
//!        --mcp-config mcp.json --strict-mcp-config --allowedTools mcp__aquafire-studio \
//!        --tools "" --system-prompt … (--session-id ID | --resume ID) "<request>"
//! ```
//!
//! The first turn creates the session with `--session-id`; later turns `--resume` it, so the
//! assistant remembers the conversation. The assistant reads the song with `song_state`, changes
//! it with `run_commands`, and sees every result, so it can check its own work.

use crate::{Error, Settings};
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command as Proc, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// Something that happened during a turn, in order.
#[derive(Debug, Clone)]
pub enum Event {
    /// More of the assistant's reply text (append to the text being shown).
    Text(String),
    /// The assistant called a tool (name without the `mcp__aquafire_studio__` prefix).
    ToolCall { id: String, name: String, input: Value },
    /// A tool's answer.
    ToolResult { id: String, text: String, is_error: bool },
    /// Something the musician should know about the run itself (a tool server that didn't start).
    Notice(String),
}

/// How a turn ended.
#[derive(Debug, Clone)]
pub struct Finished {
    /// The session to resume next turn (may be new if the old one couldn't be resumed).
    pub session_id: String,
    pub elapsed: Duration,
    pub cost_usd: Option<f64>,
    pub turns: Option<u64>,
}

/// How to start Aquafire Studio's MCP server.
#[derive(Debug, Clone)]
pub struct McpServer {
    pub command: PathBuf,
    pub args: Vec<String>,
}

/// The conversation to continue: `resume` is false for its first turn.
#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub resume: bool,
}

impl Session {
    pub fn new() -> Session {
        Session { id: new_uuid(), resume: false }
    }
}

impl Default for Session {
    fn default() -> Self {
        Session::new()
    }
}

/// A random (v4) UUID, for `--session-id`.
pub fn new_uuid() -> String {
    let mut b = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).is_ok();
    if !ok {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() ^ ((std::process::id() as u128) << 64);
        b = n.to_le_bytes();
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// What has been worked out about making these records: recipes and house rules.
pub const PLAYBOOK: &str = include_str!("playbook.md");

const CHAT: &str = r#"You are the producer inside Aquafire Studio (the app calls you that; you are its assistant and you also judge performances: see "Grading a performance" in the playbook), a small Linux DAW one musician uses to record albums. Songs start as generated stems (drums, bass, guitar, keys, synth, vocals) that the musician replaces part by part. They talk to you in a chat panel next to the song.

You work on the song only through Aquafire Studio's tools:
- song_state: what the song is right now. Call it at the start of every turn before you change or answer anything about the song (pass "levels": false when you don't need the waveform or the per-phrase activity). Never rely on an earlier turn's state: the musician edits between messages.
- run_commands: run commands, in order, exactly as if the musician pressed the buttons. Put everything one request needs in one call. Every change can be undone.
- resolve_positions: check where a position lands (bar.beat, seconds, section) before you cut or fade, when you are not sure.
- undo: take back your own changes if something came out wrong.
- notes: Markdown notes kept with the music (the library's and each song's): your memory between conversations. List and read them before a real job; write down what the next conversation will need.
- app_state / app_command: what the app shows (the mode tab, open card, lane selection, Tone page, theme, volume, devices, buffers, bounce settings) and changing it, the same as the buttons. Use them when the musician asks to see or set something in the app rather than in the song ("show me the Tone page", "open the guitar's card", "select the chorus on Lead"). Don't start playback or recording unless asked.

How to work:
1. Read the state. Work out exactly which commands do what was asked; use the musician's words for positions ("Chorus 1+2s") rather than doing tempo maths.
2. If the request is unclear, or could destroy work in a way they might not want (deleting a section without saying what happens to its bars, cutting audio for the rest of the song), ask one short question instead of guessing.
3. Run the commands. Read every result. If one failed, fix it (the error says why) and try again, or say why it can't be done.
4. Check the "after" state really matches the request (the right bars, sections and tracks). If it doesn't, undo and redo it properly.
5. Then reply in one to three plain sentences: what changed, in bars and section names ("Cut the reference guitar in Chorus, bars 33–44; it comes back at Verse 2"), or the question you need answered. Plain text only: no headings, tables or code blocks; a short "-" list is fine when listing several things.

If you only need to answer a question, read the state and answer; don't run commands.

{PLAYBOOK}

Aquafire Studio is updated often and gains commands between turns. The command list below is the current one: it overrides anything said earlier in this conversation. Before you tell the musician something can't be done, check this list; if an earlier reply of yours said a thing was impossible and the list now has a command for it, say so and do it. Never offer a workaround outside Aquafire Studio when a command here does the job.

{REFERENCE}"#;

/// The chat system prompt.
pub fn system() -> String {
    CHAT.replace("{PLAYBOOK}", PLAYBOOK.trim()).replace("{REFERENCE}", aquafire_studio_control::REFERENCE)
}

/// Where the CLI runs: a fixed folder, so sessions can be resumed and no project's CLAUDE.md or
/// settings leak in.
pub fn work_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".local/state"));
    base.join("aquafire-studio").join("assistant")
}

/// The command names the reference lists.
pub fn command_names() -> std::collections::BTreeSet<String> {
    let r = aquafire_studio_control::REFERENCE;
    r.match_indices("{\"cmd\":\"").filter_map(|(i, m)| r[i + m.len()..].split('"').next().map(str::to_string)).collect()
}

/// A resumed conversation remembers the commands of the build it started on, and its earlier
/// replies may say something "can't be done". When this build has commands that conversation
/// hasn't been told about, the turn starts by naming them. Records what this session now knows.
fn with_update_note(dir: &Path, session: &Session, request: &str) -> String {
    let path = dir.join(format!("{}.commands", session.id));
    let now = command_names();
    let known: Option<std::collections::BTreeSet<String>> = std::fs::read_to_string(&path).ok().map(|s| s.lines().map(str::to_string).collect());
    let _ = std::fs::write(&path, now.iter().cloned().collect::<Vec<_>>().join("\n"));
    if !session.resume {
        return request.to_string();
    }
    let note = match known {
        Some(k) => {
            let new: Vec<&str> = now.iter().filter(|c| !k.contains(*c)).map(String::as_str).collect();
            if new.is_empty() {
                return request.to_string();
            }
            format!("Aquafire Studio was updated since your last turn. New commands: {}. Check the command list in your instructions; anything you said earlier was impossible may be possible now.", new.join(", "))
        }
        None => "Aquafire Studio was updated since this conversation started. Check the command list in your instructions before saying anything can't be done: earlier replies may be out of date.".to_string(),
    };
    format!("[{note}]\n\n{request}")
}

fn write_mcp_config(dir: &Path, mcp: &McpServer) -> Result<PathBuf, Error> {
    let path = dir.join(format!("mcp-{}.json", std::process::id()));
    let cfg = serde_json::json!({
        "mcpServers": { "aquafire-studio": { "type": "stdio", "command": mcp.command, "args": mcp.args } }
    });
    std::fs::write(&path, serde_json::to_string_pretty(&cfg).unwrap_or_default()).map_err(|e| Error::Spawn("claude", e))?;
    Ok(path)
}

/// Runs one turn of the conversation. `on` gets every event as it happens; `cancel` stops the
/// turn. Call from a worker thread.
pub fn turn(settings: &Settings, session: &Session, request: &str, mcp: &McpServer, cancel: &AtomicBool, mut on: impl FnMut(Event)) -> Result<Finished, Error> {
    match run(settings, session, request, mcp, cancel, &mut on) {
        // The CLI lost the session (cleared state, another machine): start afresh.
        Err(Error::Failed(_, m)) if session.resume && m.contains("No conversation found") => {
            on(Event::Notice("The earlier conversation couldn't be resumed, so this starts a new one.".into()));
            run(settings, &Session::new(), request, mcp, cancel, &mut on)
        }
        r => r,
    }
}

fn run(settings: &Settings, session: &Session, request: &str, mcp: &McpServer, cancel: &AtomicBool, on: &mut dyn FnMut(Event)) -> Result<Finished, Error> {
    let started = Instant::now();
    let dir = work_dir();
    std::fs::create_dir_all(&dir).map_err(|e| Error::Spawn("claude", e))?;
    let cfg = write_mcp_config(&dir, mcp)?;
    let mut cmd = Proc::new("claude");
    cmd.args(["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--strict-mcp-config", "--allowedTools", "mcp__aquafire-studio", "--tools", ""]);
    cmd.arg("--mcp-config").arg(&cfg);
    cmd.arg("--system-prompt").arg(system());
    if session.resume {
        cmd.args(["--resume", &session.id]);
    } else {
        cmd.args(["--session-id", &session.id]);
    }
    if let Some(m) = &settings.model {
        cmd.args(["--model", m]);
    }
    cmd.current_dir(&dir);
    // Only Aquafire Studio's tools: no claude.ai connectors either.
    cmd.env("ENABLE_CLAUDEAI_MCP_SERVERS", "false");
    let request = with_update_note(&dir, session, request);
    cmd.arg("--").arg(&request);
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| Error::Spawn("claude", e))?;
    let stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let (tx, rx) = channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(l) = line else { break };
            if tx.send(l).is_err() {
                break;
            }
        }
    });
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });

    let mut last = Instant::now();
    let mut streamed_text = false;
    let mut result: Option<Value> = None;
    let mut session_id = session.id.clone();
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::Failed("claude", "stopped".into()));
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                last = Instant::now();
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                match v.get("type").and_then(Value::as_str).unwrap_or("") {
                    "system" if v.get("subtype").and_then(Value::as_str) == Some("init") => {
                        if let Some(id) = v.get("session_id").and_then(Value::as_str) {
                            session_id = id.to_string();
                        }
                        for s in v.get("mcp_servers").and_then(Value::as_array).into_iter().flatten() {
                            let status = s.get("status").and_then(Value::as_str).unwrap_or("");
                            if s.get("name").and_then(Value::as_str) == Some("aquafire-studio") && status != "connected" {
                                on(Event::Notice(format!("Aquafire Studio's tools did not start ({status}); the assistant can't see or change the song.")));
                            }
                        }
                    }
                    "stream_event" => {
                        let ev = &v["event"];
                        if ev.get("type").and_then(Value::as_str) == Some("content_block_delta")
                            && ev["delta"].get("type").and_then(Value::as_str) == Some("text_delta")
                            && let Some(t) = ev["delta"].get("text").and_then(Value::as_str)
                        {
                            streamed_text = true;
                            on(Event::Text(t.to_string()));
                        }
                    }
                    "assistant" => {
                        for b in v["message"]["content"].as_array().into_iter().flatten() {
                            match b.get("type").and_then(Value::as_str) {
                                // Already shown piece by piece, unless this CLI doesn't stream.
                                Some("text") if !streamed_text => on(Event::Text(b["text"].as_str().unwrap_or("").to_string())),
                                Some("tool_use") => {
                                    let name = b["name"].as_str().unwrap_or("");
                                    on(Event::ToolCall { id: b["id"].as_str().unwrap_or("").to_string(), name: name.strip_prefix("mcp__aquafire_studio__").unwrap_or(name).to_string(), input: b["input"].clone() });
                                }
                                _ => {}
                            }
                        }
                    }
                    "user" => {
                        for b in v["message"]["content"].as_array().into_iter().flatten() {
                            if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                                on(Event::ToolResult { id: b["tool_use_id"].as_str().unwrap_or("").to_string(), text: result_text(&b["content"]), is_error: b["is_error"].as_bool().unwrap_or(false) });
                            }
                        }
                    }
                    "result" => result = Some(v),
                    _ => {}
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if last.elapsed() > settings.timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Error::Timeout("claude", settings.timeout));
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = child.wait();
    let err = err_thread.join().unwrap_or_default();
    let Some(r) = result else {
        let msg = if err.trim().is_empty() { "ended without an answer".to_string() } else { err.trim().chars().take(400).collect() };
        return Err(Error::Failed("claude", msg));
    };
    if r.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
        let m = r.get("result").and_then(Value::as_str).map(str::to_string).or_else(|| r.get("errors").map(|e| e.to_string())).unwrap_or_else(|| err.trim().chars().take(400).collect());
        return Err(Error::Failed("claude", m));
    }
    if let Some(id) = r.get("session_id").and_then(Value::as_str) {
        session_id = id.to_string();
    }
    Ok(Finished { session_id, elapsed: started.elapsed(), cost_usd: r.get("total_cost_usd").and_then(Value::as_f64), turns: r.get("num_turns").and_then(Value::as_u64) })
}

fn result_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resumed_chat_hears_about_new_commands() {
        let names = command_names();
        assert!(names.contains("merge_tracks") && names.contains("bounce") && names.contains("set_gain"));
        let dir = std::env::temp_dir().join(format!("aquafire-studio-note-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Session::new();
        // First turn: no note, and the commands are recorded.
        assert_eq!(with_update_note(&dir, &s, "hi"), "hi");
        s.resume = true;
        assert_eq!(with_update_note(&dir, &s, "hi"), "hi");
        // An older build didn't have merge_tracks.
        let older: Vec<String> = names.iter().filter(|n| *n != "merge_tracks").cloned().collect();
        std::fs::write(dir.join(format!("{}.commands", s.id)), older.join("\n")).unwrap();
        let r = with_update_note(&dir, &s, "merge them");
        assert!(r.contains("New commands: merge_tracks.") && r.ends_with("merge them"), "{r}");
        // A session from before the commands were recorded gets the general note.
        let old = Session { id: new_uuid(), resume: true };
        assert!(with_update_note(&dir, &old, "x").starts_with("[Aquafire Studio was updated since this conversation started"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uuids_look_like_uuids() {
        let u = new_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert_ne!(u, new_uuid());
    }
}

//! `aquafire-studio-cli`: the engine without the window.
//!
//! ```text
//! aquafire-studio-cli zips [STEMS_DIR]                 list stem zips, preferred first
//! aquafire-studio-cli import ZIP [--album DIR]         import and sync a song, print the report
//! aquafire-studio-cli show SONG_DIR [--album DIR]      print a song's sync report and sections
//! aquafire-studio-cli run SONG_DIR 'JSON COMMAND'      run one engine command (as the assistant would)
//! aquafire-studio-cli ask SONG_DIR 'REQUEST'           one-shot: ask for commands, then run them
//! aquafire-studio-cli chat SONG_DIR 'REQUEST'...       the assistant with Aquafire Studio's tools (MCP), one
//!                                               turn per REQUEST in one conversation (a scratch copy is best)
//! aquafire-studio-cli mcp [--socket PATH]              the stdio MCP server (the assistant's CLI starts it)
//! aquafire-studio-cli ctl COMMAND [ARGS]               drive the running app: everything on screen
//!                                               (`ctl help` lists the commands)
//! ```

use aquafire_studio_engine::{Command, Engine, Who};
use aquafire_studio_project as project;
use std::path::PathBuf;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("ctl") {
        std::process::exit(ctl(&args[1..]));
    }
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(PathBuf::from);
    let album = flag("--album").unwrap_or_else(project::default_album_dir);
    let pos: Vec<&String> = {
        let mut v = Vec::new();
        let mut skip = false;
        for a in &args {
            if skip {
                skip = false;
                continue;
            }
            if a.starts_with("--") {
                skip = true;
                continue;
            }
            v.push(a);
        }
        v
    };
    let result = match pos.first().map(|s| s.as_str()) {
        Some("zips") => {
            let dir = pos.get(1).map(PathBuf::from).unwrap_or_else(project::default_stems_dir);
            for group in project::find_stem_zips(&dir) {
                let best = &group[0];
                let others = group.len() - 1;
                println!("{:40} {:>8}  {}{}", best.title, best.bpm.map(|b| format!("{b} BPM")).unwrap_or_else(|| "no BPM".into()), best.path.file_name().unwrap().to_string_lossy(), if others > 0 { format!("  (+{others} other)") } else { String::new() });
            }
            Ok(())
        }
        Some("import") => {
            let Some(zip) = pos.get(1) else { return usage() };
            let mut e = Engine::new(album);
            let t = std::time::Instant::now();
            e.execute(Command::ImportZip { path: PathBuf::from(zip), album: None }, Who::You).map(|label| {
                println!("{label} in {:.1?}", t.elapsed());
                report(&e);
            })
        }
        Some("show") => {
            let Some(dir) = pos.get(1) else { return usage() };
            let mut e = Engine::new(album);
            e.execute(Command::OpenSong { path: PathBuf::from(dir) }, Who::You).map(|_| report(&e))
        }
        Some("levels") => {
            // What the assistant sees of the audio: the per-beat level map. Read-only.
            let Some(dir) = pos.get(1) else { return usage() };
            let mut e = Engine::new(album);
            e.set_autosave(false);
            e.execute(Command::OpenSong { path: PathBuf::from(dir) }, Who::You).map(|_| {
                let t = std::time::Instant::now();
                let s = e.summary();
                println!("(built in {:.0?})", t.elapsed());
                for m in s.map(|s| s.levels).unwrap_or_default() {
                    println!("{} (peak {:.1} dBFS)", m.track, m.peak_db);
                    for l in m.lines {
                        println!("  {l}");
                    }
                }
            })
        }
        Some("run") => {
            let (Some(dir), Some(json)) = (pos.get(1), pos.get(2)) else { return usage() };
            let mut e = Engine::new(album);
            match serde_json::from_str::<Command>(json) {
                Ok(cmd) => e.execute(Command::OpenSong { path: PathBuf::from(dir) }, Who::You).and_then(|_| e.execute(cmd, Who::Ai)).map(|label| {
                    println!("{label}");
                    report(&e);
                }),
                Err(err) => {
                    eprintln!("not a command: {err}");
                    std::process::exit(2);
                }
            }
        }
        Some("play") => {
            // Plays the song through the interface and reports dropouts and callback timing.
            // --silent: every track and the click at -90 dB (inaudible, same work for the CPU).
            let Some(dir) = pos.get(1) else { return usage() };
            let num = |name: &str, d: u64| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(d);
            let frames = num("--frames", 64) as u32;
            let seconds = num("--seconds", 20);
            let from_bar = num("--bar", 1) as f64;
            let silent = args.iter().any(|a| a == "--silent");
            let mut e = Engine::new(album);
            e.execute(Command::OpenSong { path: PathBuf::from(dir) }, Who::You).map(|_| {
                if silent {
                    // Never write the -90 dB test levels into the song.
                    e.set_autosave(false);
                    let names: Vec<String> = e.song().map(|s| s.tracks.iter().map(|t| t.name.clone()).collect()).unwrap_or_default();
                    for n in names {
                        let _ = e.execute(Command::SetGain { track: n, db: -90.0 }, Who::You);
                    }
                    let _ = e.execute(Command::SetClickGain { db: -60.0 }, Who::You);
                }
                let _profile = aquafire_studio_audio::ProfileGuard::engage(aquafire_studio_audio::SCARLETT_CARD);
                let audio = aquafire_studio_audio::Audio::start(e.render_state(), e.transport(), frames, None, None);
                std::thread::sleep(std::time::Duration::from_millis(800));
                audio.reset_counters();
                let _ = e.execute(Command::Locate { bar: from_bar.into() }, Who::You);
                let _ = e.execute(Command::Play, Who::You);
                // Play waits for drum kits still loading; it starts from poll once they are in.
                let t0 = std::time::Instant::now();
                while e.loading().play_waiting && t0.elapsed().as_secs() < 180 {
                    e.poll();
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                let switch = num("--switch", 0) as u32;
                if switch > 0 {
                    std::thread::sleep(std::time::Duration::from_secs(seconds / 2));
                    println!("switching buffer to {switch}…");
                    audio.set_buffer(switch);
                    std::thread::sleep(std::time::Duration::from_secs(seconds - seconds / 2));
                } else {
                    std::thread::sleep(std::time::Duration::from_secs(seconds));
                }
                let st = audio.status();
                let _ = e.execute(Command::Stop, Who::You);
                println!(
                    "{} · {} frames ({:.2} ms) · {} s played · callbacks {} · xruns {} · slowest callback {} µs · callbacks over 75% of the period {}",
                    st.device, st.buffer, st.buffer as f64 / st.sample_rate.max(1) as f64 * 1000.0, seconds, st.callbacks, st.xruns, st.max_callback_us, st.late_callbacks
                );
                if silent {
                    // Put the levels back as they were.
                    while e.history().last().is_some() {
                        e.undo();
                    }
                }
            })
        }
        Some("bounce") => {
            // Renders the song like Mix mode's Bounce card: bounce SONG_DIR FOLDER [--format F]
            // [--rate HZ] [--stems] [--normalize DB]. F: wav16 wav24 wav32f flac16 flac24 mp3_320 mp3_v0.
            let (Some(dir), Some(folder)) = (pos.get(1), pos.get(2)) else { return usage() };
            let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
            let mut o = aquafire_studio_engine::bounce::Options { folder: Some(PathBuf::from(folder)), ..Default::default() };
            if let Some(f) = flag("--format") {
                match serde_json::from_value(serde_json::Value::String(f.clone())) {
                    Ok(f) => o.format = f,
                    Err(_) => {
                        eprintln!("unknown format {f}");
                        return usage();
                    }
                }
            }
            o.rate = flag("--rate").and_then(|r| r.parse().ok()).unwrap_or(0);
            o.stems = args.iter().any(|a| a == "--stems");
            o.normalize_db = flag("--normalize").and_then(|v| v.parse().ok());
            let mut e = Engine::new(album);
            e.set_autosave(false);
            e.execute(Command::OpenSong { path: PathBuf::from(dir) }, Who::You).and_then(|_| {
                let t0 = std::time::Instant::now();
                let job = e.bounce_job(&o)?;
                let r = aquafire_studio_engine::bounce::run(&job, &o, &std::sync::atomic::AtomicU32::new(0)).map_err(aquafire_studio_engine::Error::Invalid)?;
                println!("{} ({:.1} s)", r.summary(), t0.elapsed().as_secs_f64());
                for f in &r.files {
                    println!("  {}", f.display());
                }
                Ok(())
            })
        }
        Some("glitch-test") => {
            // Loopback: tone out of OUT_PATTERN, recorded from IN_PATTERN; counts glitches.
            let num = |name: &str, d: u64| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(d);
            let sflag = |name: &str, d: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| d.to_string());
            let frames = num("--frames", 64) as u32;
            let seconds = num("--seconds", 20) as u32;
            let outp = sflag("--out", "Scarlett.*Pro:playback_AUX[01]");
            let inp = sflag("--in", "Scarlett.*Pro:capture_AUX0");
            match aquafire_studio_audio::diag::glitch_test(&outp, &inp, frames, seconds) {
                Ok(r) => {
                    let verdict = if r.level_db < -40.0 { "NO SIGNAL (cable / Line mode / gain?)".to_string() } else if r.glitches.is_empty() { "CLEAN".to_string() } else { format!("{} GLITCHES", r.glitches.len()) };
                    println!(
                        "{:>5} frames ({:5.2} ms) · {:.0} s · level {:+.1} dBFS · noise {:.5} · xruns {} · {verdict}{}",
                        r.frames, r.frames as f64 / r.sample_rate.max(1) as f64 * 1000.0, r.seconds, r.level_db, r.noise, r.xruns,
                        if r.glitches.is_empty() { String::new() } else { format!(" at {}", r.glitches.iter().take(8).map(|t| format!("{t:.2}s")).collect::<Vec<_>>().join(" ")) }
                    );
                    if r.out_ports.is_empty() || r.in_port.is_empty() {
                        println!("  ports: out {:?} in {:?}", r.out_ports, r.in_port);
                    }
                    Ok(())
                }
                Err(err) => {
                    eprintln!("{err}");
                    Ok(())
                }
            }
        }
        Some("mcp") => {
            let sock = flag("--socket").unwrap_or_else(aquafire_studio_control::default_socket);
            aquafire_studio_control::mcp_stdio(&sock).map_err(|e| aquafire_studio_engine::Error::Invalid(e.to_string()))
        }
        Some("chat") => {
            let (Some(dir), true) = (pos.get(1), pos.len() > 2) else { return usage() };
            let mut e = Engine::new(album.clone());
            e.execute(Command::OpenSong { path: PathBuf::from(dir) }, Who::You).map(|_| {
                let zips = project::find_stem_zips(&project::default_stems_dir()).into_iter().map(|g| (g[0].title.clone(), g[0].path.display().to_string())).collect();
                let extra = aquafire_studio_control::Extra { zips, mode: "Arrange".into(), ..Default::default() };
                let engine = std::sync::Arc::new(std::sync::Mutex::new(e));
                let en = engine.clone();
                let sock = std::env::temp_dir().join(format!("aquafire-studio-cli-{}.sock", std::process::id()));
                let _srv = aquafire_studio_control::serve(&sock, std::sync::Arc::new(move |tool: &str, args: &serde_json::Value| aquafire_studio_control::call(&mut en.lock().unwrap(), tool, args, &extra))).expect("control socket");
                let mcp = aquafire_studio_ai::chat::McpServer { command: self_exe(), args: vec!["mcp".into(), "--socket".into(), sock.display().to_string()] };
                let cancel = std::sync::atomic::AtomicBool::new(false);
                let mut session = aquafire_studio_ai::chat::Session::new();
                for request in &pos[2..] {
                    println!("\n> {request}");
                    let r = aquafire_studio_ai::chat::turn(&aquafire_studio_ai::Settings::default(), &session, request, &mcp, &cancel, |ev| match ev {
                        aquafire_studio_ai::chat::Event::Text(t) => {
                            use std::io::Write;
                            print!("{t}");
                            let _ = std::io::stdout().flush();
                        }
                        aquafire_studio_ai::chat::Event::ToolCall { name, input, .. } => println!("\n  [tool] {name} {}", input),
                        aquafire_studio_ai::chat::Event::ToolResult { text, is_error, .. } => println!("  [{}] {}", if is_error { "error" } else { "result" }, text.chars().take(600).collect::<String>().replace('\n', " ")),
                        aquafire_studio_ai::chat::Event::Notice(n) => println!("  [notice] {n}"),
                    });
                    match r {
                        Ok(f) => {
                            println!("\n  ({:.1?}, {} turns, ${:.4})", f.elapsed, f.turns.unwrap_or(0), f.cost_usd.unwrap_or(0.0));
                            session = aquafire_studio_ai::chat::Session { id: f.session_id, resume: true };
                        }
                        Err(err) => {
                            eprintln!("assistant: {err}");
                            break;
                        }
                    }
                }
                report(&engine.lock().unwrap());
            })
        }
        Some("ask") => {
            let (Some(dir), Some(request)) = (pos.get(1), pos.get(2)) else { return usage() };
            let mut e = Engine::new(album.clone());
            e.execute(Command::OpenSong { path: PathBuf::from(dir) }, Who::You).map(|_| {
                let zips = project::find_stem_zips(&project::default_stems_dir()).into_iter().map(|g| (g[0].title.clone(), g[0].path.display().to_string())).collect();
                let ctx = aquafire_studio_ai::Context { summary: e.summary(), zips, album_songs: vec![], mode: "Arrange".into() };
                match aquafire_studio_ai::ask(&aquafire_studio_ai::Settings::default(), request, &ctx) {
                    Ok(reply) => {
                        println!("assistant ({:.1?}): {}", reply.elapsed, reply.say);
                        for r in &reply.rejected {
                            println!("  rejected: {r}");
                        }
                        for c in reply.commands {
                            match e.execute(c.clone(), Who::Ai) {
                                Ok(label) => println!("  ran: {label}"),
                                Err(err) => println!("  failed: {err} ({c:?})"),
                            }
                        }
                        report(&e);
                    }
                    Err(err) => eprintln!("assistant: {err}"),
                }
            })
        }
        _ => return usage(),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

const CTL_USAGE: &str = "aquafire-studio-cli ctl: drive the running Aquafire Studio (every button has a command here)

  ctl help                      the app's commands (layout, transport, settings, assistant, bounce, …)
  ctl help run                  the song-edit commands `ctl run` takes
  ctl state                     what the app shows right now, as JSON
  ctl song [--levels]           the open song, as JSON (the assistant's song_state)
  ctl run 'JSON' ['JSON' …]     song edits, e.g. ctl run '{\"cmd\":\"set_tempo\",\"bpm\":121}'
  ctl where POS …               where positions land (\"Chorus 1+2s\", 33.5, 1:23.5)
  ctl undo-ai [N]               undo the assistant's last N changes
  ctl COMMAND [ARG …] [K=V …]    one app command, e.g. ctl mode tone · ctl select Guitar 33 41
  ctl notes [list [WHERE]]      the notes kept with the music (WHERE: library or a song)
  ctl notes read WHERE NAME     one note; write / append WHERE NAME TEXT save one
  ctl raw TOOL ['JSON']         any control-socket tool

  --socket PATH                 another app's socket (default $XDG_RUNTIME_DIR/aquafire-studio/control.sock)
";

/// `aquafire-studio-cli ctl …`: one call to the running app's control socket. Prints the result (JSON)
/// or the error; the exit code is 0 on success, 1 when the app said no, 2 for bad usage.
fn ctl(args: &[String]) -> i32 {
    let mut args = args.to_vec();
    let socket = match args.iter().position(|a| a == "--socket") {
        Some(i) if i + 1 < args.len() => {
            let p = PathBuf::from(args.remove(i + 1));
            args.remove(i);
            p
        }
        Some(_) => {
            eprintln!("--socket needs a path");
            return 2;
        }
        None => aquafire_studio_control::default_socket(),
    };
    let levels = args.iter().position(|a| a == "--levels").map(|i| args.remove(i)).is_some();
    let json = |s: &str| serde_json::from_str::<serde_json::Value>(s).map_err(|e| format!("not JSON: {s} ({e})"));
    let call: Result<(&str, serde_json::Value), String> = match args.first().map(String::as_str) {
        None | Some("-h" | "--help") => {
            print!("{CTL_USAGE}");
            return 0;
        }
        Some("help") if args.get(1).map(String::as_str) == Some("run") => {
            println!("{}", aquafire_studio_control::REFERENCE);
            return 0;
        }
        Some("help") => {
            print!("{CTL_USAGE}");
            println!("{}", aquafire_studio_control::ui::help_text());
            return 0;
        }
        Some("state") => Ok(("app_state", serde_json::json!({}))),
        Some("song") => Ok(("song_state", serde_json::json!({ "levels": levels }))),
        Some("run") => args[1..]
            .iter()
            .map(|a| json(a))
            .collect::<Result<Vec<_>, _>>()
            .map(|v| v.into_iter().flat_map(|x| if let serde_json::Value::Array(a) = x { a } else { vec![x] }).collect::<Vec<_>>())
            .and_then(|cmds| if cmds.is_empty() { Err("run needs at least one command; `ctl help run` lists them".into()) } else { Ok(("run_commands", serde_json::json!({ "commands": cmds }))) }),
        Some("where") => Ok(("resolve_positions", serde_json::json!({ "positions": args[1..].iter().map(|a| a.parse::<f64>().map(serde_json::Value::from).unwrap_or_else(|_| a.clone().into())).collect::<Vec<_>>() }))),
        Some("undo-ai") => Ok(("undo", serde_json::json!({ "steps": args.get(1).and_then(|n| n.parse::<u32>().ok()).unwrap_or(1) }))),
        // notes | notes read WHERE NAME | notes write WHERE NAME TEXT | notes append WHERE NAME TEXT
        Some("notes") => Ok(("notes", match args.get(1).map(String::as_str) {
            None | Some("list") => args.get(2).map_or(serde_json::json!({ "action": "list" }), |w| serde_json::json!({ "action": "list", "where": w })),
            Some(action) => serde_json::json!({ "action": action, "where": args.get(2), "name": args.get(3), "text": args.get(4) }),
        })),
        Some("raw") => match args.get(1) {
            Some(tool) => args.get(2).map(|a| json(a)).unwrap_or(Ok(serde_json::json!({}))).map(|v| (tool.as_str(), v)),
            None => Err("raw needs a tool name".into()),
        },
        Some(_) => aquafire_studio_control::ui::from_words(&args).map(|v| ("app_command", v)),
    };
    let (tool, a) = match call {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    match aquafire_studio_control::request(&socket, tool, &a) {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(text) => {
            eprintln!("{text}");
            1
        }
    }
}

fn report(e: &Engine) {
    let Some(s) = e.song() else { return };
    println!("\n{} · {} tracks · {:.1} s · {:.2} BPM · bar 1 at {:.3} s · {} bars", s.name, s.tracks.len(), s.length_s, s.bpm, s.bar1_offset_s, s.bar_count());
    if let Some(r) = &s.sync {
        println!(
            "sync: {} · {} hits · {:.1}% on the grid · drift {:+.2} ms/min · measured {:.4} BPM",
            if r.on_the_grid { "ON THE GRID" } else { "DRIFTS" },
            r.hits,
            r.on_grid * 100.0,
            r.drift_ms_per_min,
            r.measured_bpm
        );
        println!("per-20 s median offsets (ms): {}", r.windows_ms.iter().map(|v| format!("{v:+.1}")).collect::<Vec<_>>().join(" "));
    }
    println!("sections:");
    for sec in &s.sections {
        println!("  {:16} {:24} {}", sec.name, sec.span(s.beats_per_bar), sec.note);
    }
    if !e.notes.is_empty() {
        println!("noticed:");
        for n in &e.notes {
            println!("  · {n}");
        }
    }
}

/// This program's own path (for the MCP server command), even after a rebuild replaced the file.
fn self_exe() -> PathBuf {
    let p = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("aquafire-studio-cli"));
    let s = p.display().to_string();
    s.strip_suffix(" (deleted)").map(PathBuf::from).unwrap_or(p)
}

fn usage() {
    eprintln!("usage:\n  aquafire-studio-cli zips [STEMS_DIR]\n  aquafire-studio-cli import ZIP [--album DIR]\n  aquafire-studio-cli show SONG_DIR\n  aquafire-studio-cli bounce SONG_DIR FOLDER [--format wav24|flac24|mp3_320|…] [--rate HZ] [--stems] [--normalize DB]\n  aquafire-studio-cli run SONG_DIR 'JSON COMMAND'\n  aquafire-studio-cli ask SONG_DIR 'REQUEST'\n  aquafire-studio-cli chat SONG_DIR 'REQUEST'...\n  aquafire-studio-cli mcp [--socket PATH]\n  aquafire-studio-cli ctl help   (drive the running app)");
    std::process::exit(2);
}

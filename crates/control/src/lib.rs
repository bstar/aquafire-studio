//! STAR/FIRE control: the assistant's way in.
//!
//! The running app (or `starfire-cli ask`) listens on a Unix socket. The assistant's CLI starts
//! `starfire mcp --socket PATH`, a small stdio [MCP](https://modelcontextprotocol.io) server that
//! forwards each tool call to that socket, so the assistant changes the song through the same
//! [`starfire_engine::Command`]s the buttons use, sees every result, and can check its work:
//!
//! ```text
//! claude ──stdio/JSON-RPC──▶ starfire mcp ──socket/JSON lines──▶ STAR/FIRE (engine)
//! ```
//!
//! Tools: `song_state`, `run_commands`, `resolve_positions`, `undo` (see [`tools`]).
//! Socket protocol: one JSON object per line each way, `{"tool":…,"args":{…}}` →
//! `{"ok":bool,"text":"…"}`.

use serde_json::{Value, json};
use starfire_engine::{Command, Engine, Pos, Who, fmt_bar, resolve_pos};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The command reference: what every command does and how to say positions. Shown to the
/// assistant in its system prompt and in the `run_commands` tool description.
pub const REFERENCE: &str = r#"Commands (JSON objects with a "cmd" field; bars are 1-based, end_bar is exclusive):
- {"cmd":"import_zip","path":P}            import one of the listed stem zips (use the exact path)
- {"cmd":"open_song","path":P}             open a song folder from the album
- {"cmd":"analyze_sync"}                   re-run the drum analysis (tempo grid, bar 1, sections)
- {"cmd":"set_tempo","bpm":N}
- {"cmd":"set_bar1","seconds":N}           where bar 1 starts in the audio
- {"cmd":"nudge_bar1","ms":N}              negative is earlier
- {"cmd":"set_gain","track":NAME,"db":N}   0 is unity, -12 is a lot quieter
- {"cmd":"set_pan","track":NAME,"pan":N}   -1 hard left, 0 centre, 1 hard right (0.3 = R30)
- {"cmd":"set_mute","track":NAME,"on":B}
- {"cmd":"set_solo","track":NAME,"on":B}
- {"cmd":"set_sections","sections":[{"name":S,"start_bar":N,"end_bar":N,"note":S}, ...]}   replaces ALL sections; no overlaps; cover the song
- {"cmd":"rename_section","from":S,"to":S}
- {"cmd":"rename_song","name":S}  (the title shown everywhere; the folder keeps its name)
- {"cmd":"split_section","at_bar":POS,"name":S}   slice the section holding at_bar in two there (moved to the nearest beat; add "snap":"bar" for the nearest bar line, or "eighth", "sixteenth", "off"); the first part keeps its name, the second is a new section called name (e.g. split Chorus at "Chorus+6 bars" into "Post-Chorus"). Prefer this to set_sections for one change.
- {"cmd":"move_section_edge","name":S,"edge":"start","to_bar":POS}   move a section's start (or "edge":"end": its end, exclusive, i.e. the bar line after its last bar) to another position (moved to the nearest beat unless "snap" says "bar", "eighth", "sixteenth" or "off"; e.g. "to_bar":"Chorus 1-1 beat" starts it a beat early, a pickup); a neighbour sharing that border moves with it. Prefer this to set_sections for one change.
- {"cmd":"delete_section","name":S,"then":THEN}   delete a section; THEN is "merge_previous", "merge_next", "leave_gap" or "close_gap". merge_previous/merge_next: the neighbour takes its bars; leave_gap: the bars stay with no section; close_gap: the bars and their audio are taken out of the song and everything after moves up (only when the user wants the music itself removed). If the user doesn't say, ask which.
- {"cmd":"set_master_gain","db":N}       master level; default -6 dB of headroom (the stems sum above 0 dBFS)
- {"cmd":"set_click","on":B}  {"cmd":"set_click_gain","db":N}
- {"cmd":"set_loop","start_bar":N,"end_bar":N}   (N may be fractional: 16.75 is beat 4 of bar 16 in 4/4)  {"cmd":"loop_section","name":S}  {"cmd":"clear_loop"}
- {"cmd":"locate","bar":POS}  {"cmd":"play"}  {"cmd":"stop"}


Tracks, merging and bouncing (STAR/FIRE CAN do all of this; the musician also has these on the Track card, opened by clicking a track name, and the Bounce card in Mix mode):
- {"cmd":"merge_tracks","tracks":["Keyboard","Synth"],"name":"Keys + Synth","keep_originals":false}   combine two or more tracks into ONE new track: their clips, fades, levels and pan are rendered (bounced) into a new audio file, audio/<name> (merged).wav, and a new track plays it in the first track's place. Mute and solo are ignored. The originals are removed (keep_originals true keeps them, muted, for comparing). One undo step brings everything back. This is the answer to "merge", "combine", "join", "bounce down", "consolidate", "make X and Y one track", "glue the guitars together". Pick a short name from the parts ("Keys + Synth", "Guitars", "Vocals") unless the musician gives one. The new track starts at 0 dB, centre (the levels are already in the audio).
- {"cmd":"bounce","range":"song","stems":false,"format":"flac24","rate":44100,"normalize_db":-1}   export a file: the mix through the master and limiter (or, with stems true, each audible track as its own file in a "<song> stems" folder) into the folder the musician chose; "bounce" in the state shows that folder and the saved settings. range "song" or "loop"; format "wav16", "wav24", "wav32f", "flac16", "flac24", "mp3_320" or "mp3_v0"; rate 44100 or 48000; normalize_db -1 or -0.3 peaks the file there (leave it out to keep the level as mixed). Give only what the musician asked for; anything left out uses the saved settings. If "bounce.folder" is null, it fails: ask them to pick a folder on the Bounce card in Mix mode (you can't choose one). It takes a few seconds; reply with the file it wrote. "Export", "render", "mixdown", "make an MP3" all mean bounce. Merging tracks inside the song is merge_tracks, not bounce.
- {"cmd":"rename_track","track":NAME,"name":S}  {"cmd":"delete_track","track":NAME}   undoable; deleting leaves the audio file on disk
- {"cmd":"group_tracks","tracks":["Gtr L","Gtr R"],"group":"Guitars"}   put tracks in a group (a folder, like a bus): it is made if no group has that name, otherwise they join it. Grouped tracks sit side by side under one header with its own mute, solo, level and pan, which act on all of them on top of each track's own. "Group", "put in a folder", "bus these", "make a guitars group" all mean this. Use the role for the name ("Guitars", "Vocals", "Drums") unless given one. A track is in one group at most.
- {"cmd":"ungroup_tracks","tracks":["Gtr R"]}   take tracks out of their group (the group goes when it is empty)
- {"cmd":"set_group","group":"Guitars","db":-3}   change a group; give only what changes: "name" (rename), "db" (group level, added to each track's), "pan" (−1…+1, a balance on the group), "mute", "solo" (a soloed group plays all its tracks), "folded" (true shows the group as one column)
- {"cmd":"delete_group","group":"Guitars"}   remove the group; its tracks stay, with their own settings. "groups" in the state lists the groups, their tracks and settings.
When "selection" names a track ("the track X (its card is open)"), "this track" or "it" means that track; "the group X" means that group.
Practice (these apply only while the Practice tab is showing, "practice.active" in the state; they are settings saved with the song, not undo steps):
- {"cmd":"set_count_in","bars":N,"each_pass":B}   N bars of click (0–4, 0 = off) before playback starts; each_pass true also counts in before every loop pass (leave it out to keep it)
- {"cmd":"set_practice_part","track":NAME}        the part the musician is learning or replacing ("none" for none)
- {"cmd":"set_part_level","db":N}                 that part's level while practising: -60 mutes it, -12 dims it, 0 is as mixed
- {"cmd":"compare_part","on":B}                   A/B: on plays the part at its mix level to hear how it goes, off dims it again
- {"cmd":"set_speed","percent":N}                 50–100; slows the song without changing its pitch (the click follows)
"Help me learn the chorus guitar" is: set_practice_part guitar, set_part_level -60 (or -12 to keep a guide), loop_section, and a count-in if none is set. If the user isn't in Practice, say these take effect on the Practice tab.

Guitar tone (no song needed; "tone" in the state shows the current tone, what loaded, and the album's saved tones, amp captures and cab IRs; tone changes save at once and are not undo steps). Chain: input → boost → pedal capture → amp capture → gate → EQ → cab (IR A/B blend) → output → delay, reverb.
- {"cmd":"set_tone","path":P,"value":V}       one setting; P is e.g. "amp.input_db" (drive into the amp), "amp.output_db", "amp.level" ("normalized" default, "raw", "calibrated"), "gate.threshold_db" (-100..-20), "gate.on", "compressor.on", "compressor.threshold_db" (-60..0, lower = more sustain), "compressor.ratio" (1..20), "compressor.attack_ms", "compressor.release_ms", "compressor.level_db" (make-up), "compressor.blend" (0 dry..1, parallel), "boost.on", "boost.level_db", "boost.tight_hz" (low cut before the amp), "boost.mid_db", "phaser.on", "phaser.rate_hz" (0.01..10), "phaser.depth" (0..1), "phaser.feedback" (0..0.9), "phaser.mix" (0.5 classic), "eq.bass_db|mid_db|treble_db" (±12), "eq.mid_hz", "eq.low_cut_hz", "eq.high_cut_hz", "cab.on", "cab.blend" (0 = A, 1 = B), "delay.on", "delay.beats" (0.75 = dotted eighth, synced to the song tempo), "delay.feedback", "delay.mix", "reverb.on", "reverb.size", "reverb.mix", "input_db", "output_db"
- {"cmd":"load_capture","slot":"amp"|"pedal","path":P}   a .nam file from "tone.amps" ("none" empties the slot)
- {"cmd":"load_cab","slot":"a"|"b","path":P}             a .wav IR from "tone.cabs" ("none" empties it). If "tone.amp_includes_cab" is true, suggest cab.on false.
- {"cmd":"open_tone","name":S}  {"cmd":"new_tone","name":S,"copy":B}  {"cmd":"rename_tone","name":S}   saved tones; copy true starts from the current tone (do this before big changes so the user can go back)
- {"cmd":"set_monitor","on":B,"db":N}        hear the guitar through the tone
- {"cmd":"set_interface_level","dbu":N}      the interface's level at 0 dBFS (Scarlett instrument input at minimum gain ≈ +12); calibrated captures then hear the guitar as hard as the real amp did
Describe tone moves in player's terms ("more drive", "tighter low end", "less fizz": lower eq.high_cut_hz or eq.treble_db) and keep steps small (2–3 dB).

Editing audio (like Logic's regions). Each track plays clips: pieces of its file on the timeline. "track" may be "all" where noted. The state lists edited tracks under "clips"; a track not listed plays its whole file.

Positions (POS below, and "bar" in locate) are a bar number or a text position, so you never need to do tempo maths:
- a bar, fractional allowed: 33, 33.5 (halfway through bar 33; in 4/4 that is beat 3)
- a section by name: "Chorus 1" (its first downbeat), "Chorus 1 end" (where it ends, i.e. the next section's start)
- a time in the audio: "83.5s", "1:23.5"; "song end"
- plus or minus offsets in s, ms, bars or beats: "Chorus 1+2s", "Verse 2+1 bar", "Chorus 1 end-4 beats", "bar 33+500ms"
Use the user's own words: "two seconds into the first chorus" is "Chorus 1+2s"; "the last bar of the bridge" starts at "Bridge end-1 bar". Section names must match the state's "sections".
- {"cmd":"split_clip","track":NAME,"bar":POS}                       cut a clip in two (track may be "all")
- {"cmd":"cut_region","track":NAME,"start_bar":POS,"end_bar":POS}   remove the audio in that range, leaving silence (track may be "all")
- {"cmd":"mute_region","track":NAME,"start_bar":POS,"end_bar":POS,"on":B}   silence a range but keep the clip on the lane (track may be "all")
- {"cmd":"trim_clip","track":NAME,"at_bar":POS,"start_bar":POS,"end_bar":POS}   move the edges of the clip playing at at_bar; leave out start_bar or end_bar to keep that edge
- {"cmd":"set_fades","track":NAME,"at_bar":POS,"fade_in_ms":N,"fade_out_ms":N}   fades at the edges of the clip at at_bar; give either or both; 0 removes
- {"cmd":"fade","track":NAME,"direction":"out","from":POS,"to":POS,"silent_until":POS}   fade out ANYWHERE and clip out what follows: full level at from, silent at to, and the audio after it CUT (removed from the lane, like a clipped region) up to silent_until. Leave silent_until out to clip to the end of the section the fade is in; give "song end" only if the user wants the part gone for the rest of the song. Splits the clip for you; no cut_region needed afterwards (track may be "all")
- {"cmd":"fade","track":NAME,"direction":"in","from":POS,"to":POS,"silent_from":POS}     fade in anywhere: the audio from silent_from (default: the section's start) up to from is cut, then it rises from silence at from to full level at to
- {"cmd":"set_clip_gain","track":NAME,"at_bar":POS,"db":N}
- {"cmd":"delete_clip","track":NAME,"at_bar":POS}
- {"cmd":"restore_track","track":NAME}                              throw away all clip edits on a track: the whole file plays again (track may be "all")
- {"cmd":"add_track","name":NAME,"kind":"guitar"|"bass"|"vocal"}   Record: a new empty track at the right, armed
- {"cmd":"arm","track":NAME}                                       Record: the track Record records onto (one at a time; null disarms)
- {"cmd":"record"}                                                 Record: start recording the armed track after the count-in (with a loop: from the loop start, every pass a take; without: from the playhead until stop). Again stops. The musician plays, so only start it when they ask
- {"cmd":"pick_take","track":NAME,"take":N}                        Record: take N plays where it was recorded ("record" in song_state lists the takes)
- {"cmd":"delete_take","track":NAME,"take":N}                      Record: remove take N (undo brings it back)
- {"cmd":"listen_take","track":NAME,"take":N}                      Record: play take N on its own, once
Pick the fade by what the user wants: "fade the vocal out two seconds into Chorus 1" is fade out from "Chorus 1+2s" to the end of a fade length (2–4 s unless they give one, e.g. to "Chorus 1+5s"); "fade it and clip it", "fade and cut the rest" or "get rid of the tail" all mean one fade command: it already clips. "The rest" means the rest of that section unless the user says the song; the part comes back in later sections. Use "levels" to check where the part plays again and say so ("the vocal comes back at Verse 2, bar 65"). Use set_fades only to shape the existing edges of a clip. A fade can't span a gap or an existing split; split work into one fade per clip if it must. Fades go to silence; there is no partial volume ride yet (say so if asked to "duck" or "bring down" a part over time, and offer a fade or set_clip_gain on a split-out piece instead).
Cuts and splits get a tiny automatic declick, so they never pop; use set_fades for audible fades. To "clip out" a part (e.g. the original guitar in bars 33–40), use cut_region; to keep it for later, use mute_region. After a cut, add short fades (10–50 ms) only if asked or if the cut lands mid-note.

You can't hear the audio or see the screen, but song_state has "levels": each track's waveform as text, one character per beat, 8 bars per line, as it plays now (after edits). Read it like the lanes on screen: dots are gaps, digits are loudness ("level_legend" explains the scale). Use it to find where a part enters, stops, gets loud or quiet, and to put cuts, fades and section boundaries on the right beat. Point to bars and beats from it when you explain what you see.

When naming sections (Intro, Verse 1, Pre-Chorus, Chorus, Solo, Bridge, Breakdown, Outro…), use the per-phrase "activity": the lead vocal marks verses and choruses, choruses usually add backing vocals and synth, a long stretch with guitar and drums but no vocal in the middle of the song is usually the guitar solo. Section boundaries fall on 4- or 8-bar phrases. Keep the note short ("backing vocals + synth")."#;

/// MCP tool definitions (`tools/list`).
pub fn tools() -> Value {
    json!([
        {
            "name": "song_state",
            "description": "The open song as STAR/FIRE has it right now: tempo, bar 1, bar count, tracks (gain, mute, solo), sections, clip edits, loop, playhead, what the musician has selected, recent changes (who made them), the stem zips that can be imported and the album's songs. With levels (default true) it adds every track's per-beat loudness map and the per-phrase activity, which is how you 'see' the audio. Call it before changing anything, and again afterwards if you need to check more than run_commands reports.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "levels": { "type": "boolean", "description": "Include the per-beat level maps and per-phrase activity (large). Default true." }
                }
            }
        },
        {
            "name": "run_commands",
            "description": format!("Runs STAR/FIRE commands in order, exactly as if the musician pressed the buttons. Each one is undoable and shows in Recent changes as the assistant's. Stops at the first command that fails (later ones are skipped and listed). Returns what each command did or why it failed, then the song afterwards (sections, clips, tracks, loop) so you can check the result matches the request.\n\n{REFERENCE}"),
            "inputSchema": {
                "type": "object",
                "properties": {
                    "commands": { "type": "array", "items": { "type": "object", "properties": { "cmd": { "type": "string" } }, "required": ["cmd"] }, "description": "Commands to run, in order." }
                },
                "required": ["commands"]
            }
        },
        {
            "name": "resolve_positions",
            "description": "Shows where positions land without changing anything: each POS (a bar number, \"Chorus 1+2s\", \"Verse 2 end-1 bar\", \"1:23.5\", …) as a bar.beat, seconds, and the section it falls in. Use it when you are not sure a position means what you think before cutting or fading.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "positions": { "type": "array", "items": { "type": ["string", "number"] } }
                },
                "required": ["positions"]
            }
        },
        {
            "name": "undo",
            "description": "Undoes your own most recent changes (only changes the assistant made; it stops at one the musician made). Use it to take back a mistake before trying again.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "steps": { "type": "integer", "minimum": 1, "description": "How many changes to undo. Default 1." }
                }
            }
        }
    ])
}

/// What the app knows that the engine doesn't. Refreshed by the app before each request.
#[derive(Debug, Clone, Default)]
pub struct Extra {
    /// Stem zips that can be imported: (song title, path).
    pub zips: Vec<(String, String)>,
    /// Songs already in the album: (name, folder).
    pub album_songs: Vec<(String, String)>,
    /// Current mode tab.
    pub mode: String,
    /// The musician's selection in the lanes, in words ("Guitar, bars 33–40").
    pub selection: Option<String>,
}

fn pairs(v: &[(String, String)], a: &str, b: &str) -> Value {
    Value::Array(v.iter().map(|(x, y)| json!({ a: x, b: y })).collect())
}

/// The song in brief: what `run_commands` reports afterwards.
fn brief(e: &Engine) -> Value {
    let tone = serde_json::to_value(e.tone.summary()).unwrap_or_default();
    let Some(s) = e.song() else { return json!({ "song": null, "tone": tone }) };
    let sum = e.summary();
    json!({
        "tone": tone,
        "song": s.name,
        "bpm": s.bpm,
        "bar1_offset_s": s.bar1_offset_s,
        "bars": s.bar_count(),
        "length_s": (s.length_s * 100.0).round() / 100.0,
        "tracks": sum.as_ref().map(|x| x.tracks.clone()).unwrap_or_default(),
        "groups": s.groups.iter().map(|g| json!({ "name": g.name, "tracks": s.members(g.id).map(|t| t.name.clone()).collect::<Vec<_>>(), "db": g.gain_db, "pan": starfire_model::pan_label(g.pan), "mute": g.mute, "solo": g.solo, "folded": g.folded })).collect::<Vec<_>>(),
        "sections": s.sections.iter().map(|x| json!({ "name": x.name, "start_bar": x.start_bar, "end_bar": x.end_bar, "span": x.span(s.beats_per_bar), "note": x.note })).collect::<Vec<_>>(),
        "clips": sum.as_ref().map(|x| x.clips.clone()).unwrap_or_default(),
        "loop_bars": e.loop_bars(),
        "click": s.click.enabled,
        "master_db": s.master_db,
        "practice": sum.as_ref().map(|x| serde_json::to_value(&x.practice).unwrap_or_default()),
        "record": serde_json::to_value(e.record_summary()).unwrap_or_default(),
    })
}

fn playhead(e: &Engine) -> Value {
    let Some(s) = e.song() else { return Value::Null };
    let t = e.transport();
    let at = t.position() as f64 / s.sample_rate.max(1) as f64;
    let (bar, beat) = s.bar_beat(at);
    json!({ "bar_beat": format!("{bar}.{beat}"), "seconds": (at * 100.0).round() / 100.0, "playing": t.playing(), "section": s.section_at_bar(s.s_to_bar(at)).map(|x| x.name.clone()) })
}

fn song_state(e: &Engine, args: &Value, extra: &Extra) -> Value {
    let levels = args.get("levels").and_then(Value::as_bool).unwrap_or(true);
    let mut v = brief(e);
    if let Some(sum) = e.summary().filter(|_| levels) {
        v["levels"] = serde_json::to_value(&sum.levels).unwrap_or_default();
        v["level_legend"] = json!(sum.level_legend);
        v["activity"] = json!(sum.activity);
    }
    if let Some(sync) = e.song().and_then(|s| s.sync.clone()) {
        v["sync"] = serde_json::to_value(sync).unwrap_or_default();
    }
    v["song_folder"] = json!(e.song_dir().map(|p| p.display().to_string()));
    v["playhead"] = playhead(e);
    v["selection"] = json!(extra.selection);
    v["mode"] = json!(extra.mode);
    let b = starfire_engine::bounce::Options::load(e.album_dir());
    v["bounce"] = json!({
        "folder": b.folder.as_ref().map(|f| f.display().to_string()),
        "format": serde_json::to_value(b.format).unwrap_or_default(),
        "label": b.format.label(),
        "rate": if b.rate == 0 { json!("song") } else { json!(b.rate) },
        "range": serde_json::to_value(b.range).unwrap_or_default(),
        "stems": b.stems,
        "normalize_db": b.normalize_db,
    });
    let h = e.history();
    v["recent_changes"] = json!(h.iter().rev().take(12).map(|c| format!("{}: {}", if c.who == Who::Ai { "assistant" } else { "musician" }, c.label)).collect::<Vec<_>>());
    if !e.notes.is_empty() {
        v["noticed"] = json!(e.notes);
    }
    v["stem_zips"] = pairs(&extra.zips, "title", "path");
    v["album_songs"] = pairs(&extra.album_songs, "name", "folder");
    v
}

fn run_commands(e: &mut Engine, args: &Value) -> Result<Value, String> {
    let list = args.get("commands").and_then(Value::as_array).ok_or("run_commands needs \"commands\": an array of command objects")?;
    let mut results = Vec::new();
    let mut failed = false;
    let mut skipped = Vec::new();
    for c in list {
        if failed {
            skipped.push(c.clone());
            continue;
        }
        let r = serde_json::from_value::<Command>(c.clone())
            .map_err(|err| format!("not a STAR/FIRE command: {err}"))
            .and_then(|cmd| e.execute(cmd, Who::Ai).map_err(|err| err.to_string()));
        match r {
            Ok(m) => results.push(json!({ "command": c, "ok": true, "result": m })),
            Err(m) => {
                failed = true;
                results.push(json!({ "command": c, "ok": false, "error": m }));
            }
        }
    }
    let mut v = json!({ "results": results, "after": brief(e) });
    if !skipped.is_empty() {
        v["skipped_after_failure"] = Value::Array(skipped);
    }
    Ok(v)
}

fn resolve_positions(e: &Engine, args: &Value) -> Result<Value, String> {
    let s = e.song().ok_or("no song is open")?;
    let list = args.get("positions").and_then(Value::as_array).ok_or("resolve_positions needs \"positions\": an array")?;
    Ok(Value::Array(
        list.iter()
            .map(|p| {
                let pos: Result<Pos, _> = serde_json::from_value(p.clone());
                match pos.map_err(|e| e.to_string()).and_then(|pos| resolve_pos(s, &pos)) {
                    Ok(sec) => {
                        let bar = s.s_to_bar(sec);
                        let (b, beat) = s.bar_beat(sec);
                        json!({ "pos": p, "bar": fmt_bar((bar * 1000.0).round() / 1000.0), "bar_beat": format!("{b}.{beat}"), "seconds": (sec * 1000.0).round() / 1000.0, "section": s.section_at_bar(bar).map(|x| x.name.clone()) })
                    }
                    Err(err) => json!({ "pos": p, "error": err }),
                }
            })
            .collect(),
    ))
}

fn undo(e: &mut Engine, args: &Value) -> Value {
    let steps = args.get("steps").and_then(Value::as_u64).unwrap_or(1).max(1);
    let mut undone = Vec::new();
    let mut stopped = None;
    for _ in 0..steps {
        match e.history().last() {
            Some(c) if c.who == Who::Ai => undone.extend(e.undo()),
            Some(c) => {
                stopped = Some(format!("stopped at a change the musician made: {}", c.label));
                break;
            }
            None => {
                stopped = Some("nothing left to undo".to_string());
                break;
            }
        }
    }
    json!({ "undone": undone, "stopped": stopped, "after": brief(e) })
}

/// Runs one tool on the engine. `Ok` is the tool's JSON result, `Err` a message for the assistant.
pub fn call(e: &mut Engine, tool: &str, args: &Value, extra: &Extra) -> Result<Value, String> {
    match tool {
        "song_state" => Ok(song_state(e, args, extra)),
        "run_commands" => run_commands(e, args),
        "resolve_positions" => resolve_positions(e, args),
        "undo" => Ok(undo(e, args)),
        other => Err(format!("STAR/FIRE has no tool called {other}")),
    }
}

/// `$XDG_RUNTIME_DIR/starfire/control.sock` (the running app's socket).
pub fn default_socket() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("starfire").join("control.sock")
}

/// Answers one tool call: `(tool, args) -> Ok(result) | Err(message)`.
pub type Handler = dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync;

/// A listening control socket; the socket file is removed when this is dropped.
pub struct Server {
    path: PathBuf,
}

impl Server {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Listens on `path` and answers each request with `handler`, one thread per connection.
pub fn serve(path: &Path, handler: Arc<Handler>) -> std::io::Result<Server> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // A socket left by a previous run that didn't exit cleanly.
    if path.exists() && UnixStream::connect(path).is_err() {
        let _ = std::fs::remove_file(path);
    }
    let listener = UnixListener::bind(path)?;
    let p = path.to_path_buf();
    std::thread::Builder::new().name("control".into()).spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let h = handler.clone();
            let _ = std::thread::Builder::new().name("control-conn".into()).spawn(move || serve_conn(conn, &*h));
        }
    })?;
    log::info!("control socket listening on {}", p.display());
    Ok(Server { path: path.to_path_buf() })
}

fn serve_conn(conn: UnixStream, h: &Handler) {
    let Ok(mut out) = conn.try_clone() else { return };
    for line in BufReader::new(conn).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(req) => {
                let tool = req.get("tool").and_then(Value::as_str).unwrap_or("");
                let args = req.get("args").cloned().unwrap_or(json!({}));
                log::info!("assistant tool call: {tool} {}", short(&args.to_string(), 300));
                match h(tool, &args) {
                    Ok(v) => json!({ "ok": true, "text": serde_json::to_string_pretty(&v).unwrap_or_default() }),
                    Err(m) => json!({ "ok": false, "text": m }),
                }
            }
            Err(e) => json!({ "ok": false, "text": format!("bad request: {e}") }),
        };
        if writeln!(out, "{reply}").is_err() {
            break;
        }
    }
}

fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

/// Sends one tool call to a control socket. `Ok(text)` on success, `Err(text)` when the tool
/// failed or STAR/FIRE could not be reached.
pub fn request(socket: &Path, tool: &str, args: &Value) -> Result<String, String> {
    let mut s = UnixStream::connect(socket).map_err(|e| format!("STAR/FIRE is not reachable at {} ({e}). Is it running?", socket.display()))?;
    writeln!(s, "{}", json!({ "tool": tool, "args": args })).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&line).map_err(|e| format!("STAR/FIRE sent a bad reply: {e}"))?;
    let text = v.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    if v.get("ok").and_then(Value::as_bool).unwrap_or(false) { Ok(text) } else { Err(text) }
}

const INSTRUCTIONS: &str = "STAR/FIRE's song. Call song_state first, change things only with run_commands, read every result, and check the song afterwards matches what the musician asked.";

/// The stdio MCP server: JSON-RPC 2.0, one message per line, forwarding tool calls to `socket`.
/// Returns when stdin closes.
pub fn mcp_stdio(socket: &Path) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            writeln!(stdout, "{}", json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } }))?;
            stdout.flush()?;
            continue;
        };
        if let Some(reply) = mcp_reply(socket, &msg) {
            writeln!(stdout, "{reply}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

/// The answer to one JSON-RPC message (`None` for notifications).
fn mcp_reply(socket: &Path, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let result = match method {
        "initialize" => json!({
            "protocolVersion": params.get("protocolVersion").cloned().unwrap_or(json!("2025-06-18")),
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "starfire", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let (text, is_error) = match request(socket, name, &args) {
                Ok(t) => (t, false),
                Err(t) => (t, true),
            };
            json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
        }
        _ => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("unknown method {method}") } })),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_documented_command_parses() {
        for line in REFERENCE.lines().filter(|l| l.trim_start().starts_with("- {")) {
            for part in line.split("  ").filter(|p| p.contains("{\"cmd\"")) {
                let json = &part[part.find('{').unwrap()..=part.rfind('}').unwrap()];
                let filled = json
                    .replace(":POS", ":\"Chorus 1+2s\"")
                    .replace(":P", ":\"/x\"")
                    .replace(":V", ":1")
                    .replace("\"|\"pedal\"", "\"")
                    .replace("\"|\"b\"", "\"")
                    .replace("\"|\"bass\"|\"vocal\"", "\"")
                    .replace(":NAME", ":\"Drums\"")
                    .replace(":N", ":1")
                    .replace(":B", ":true")
                    .replace(":S", ":\"a\"")
                    .replace(", ...]", "]");
                for then in ["merge_previous", "merge_next", "leave_gap", "close_gap"] {
                    let filled = filled.replace(":THEN", &format!(":\"{then}\""));
                    serde_json::from_str::<Command>(&filled).unwrap_or_else(|e| panic!("{filled}: {e}"));
                }
            }
        }
    }

    #[test]
    fn mcp_lists_tools_and_reports_an_unreachable_app() {
        let sock = std::env::temp_dir().join(format!("starfire-test-{}.sock", std::process::id()));
        let init = mcp_reply(&sock, &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } })).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "starfire");
        assert!(mcp_reply(&sock, &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());
        let list = mcp_reply(&sock, &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["song_state", "run_commands", "resolve_positions", "undo"]);
        let call = mcp_reply(&sock, &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "song_state", "arguments": {} } })).unwrap();
        assert_eq!(call["result"]["isError"], true);
    }

    #[test]
    fn socket_round_trip_and_stop_at_first_failure() {
        let sock = std::env::temp_dir().join(format!("starfire-test-rt-{}.sock", std::process::id()));
        let engine = Arc::new(std::sync::Mutex::new(Engine::new(std::env::temp_dir())));
        let e2 = engine.clone();
        let _srv = serve(&sock, Arc::new(move |tool: &str, args: &Value| call(&mut e2.lock().unwrap(), tool, args, &Extra::default()))).unwrap();
        // No song open: the first command fails and the second is skipped.
        let r = request(&sock, "run_commands", &json!({ "commands": [{ "cmd": "set_tempo", "bpm": 120 }, { "cmd": "play" }] })).unwrap();
        let v: Value = serde_json::from_str(&r).unwrap();
        assert_eq!(v["results"][0]["ok"], false);
        assert_eq!(v["skipped_after_failure"].as_array().unwrap().len(), 1);
        let bad = request(&sock, "run_commands", &json!({ "commands": [{ "cmd": "frobnicate" }] })).unwrap();
        assert!(bad.contains("not a STAR/FIRE command"));
        assert!(request(&sock, "nope", &json!({})).is_err());
    }
}

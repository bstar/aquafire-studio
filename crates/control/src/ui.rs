//! The app's own commands: everything on screen that isn't a song edit (song edits are
//! [`crate::REFERENCE`]'s commands, sent with `run_commands`).
//!
//! The socket's `app_command` tool takes one of these (`{"cmd":"mode","mode":"tone"}`); `app_state`
//! returns what the app shows right now; `app_help` returns this table. `aquafire-studio-cli ctl` and the
//! assistant (over MCP) use the same table, so every button has a command and the
//! help can't drift from what the app accepts (a test in the ui crate parses every example).

use serde_json::{Value, json};

/// One app command: its name, its arguments (`?` marks an optional one; positional CLI
/// arguments fill them in this order), what it does, and an example the app must accept.
pub struct Spec {
    pub name: &'static str,
    pub args: &'static [&'static str],
    pub help: &'static str,
    pub example: &'static str,
    /// Heading in `ctl help`.
    pub group: &'static str,
}

const fn s(group: &'static str, name: &'static str, args: &'static [&'static str], help: &'static str, example: &'static str) -> Spec {
    Spec { name, args, help, example, group }
}

pub const COMMANDS: &[Spec] = &[
    // Layout
    s("Layout", "mode", &["mode"], "Switch the right-hand column's tab: tone (the Sound tab), arrange, practice, record, mix or producer (chat means the same).", r#"{"cmd":"mode","mode":"tone"}"#),
    s("Layout", "select_track", &["track?"], "Open a track's card (name or id); no track closes it. Same as clicking the track's name.", r#"{"cmd":"select_track","track":"Guitar"}"#),
    s("Layout", "select_group", &["group?"], "Open a group's card (name or id); no group closes it.", r#"{"cmd":"select_group","group":"Drums"}"#),
    s("Layout", "select", &["track", "from", "to?"], "Select in the lanes: the clip at FROM, or the range FROM–TO (bars or any position: \"Chorus 1\", \"1:23.5\").", r#"{"cmd":"select","track":"Guitar","from":33,"to":41}"#),
    s("Layout", "clear_selection", &[], "Clear the lane selection (Esc).", r#"{"cmd":"clear_selection"}"#),
    s("Layout", "range_all_tracks", &["on"], "Whether a range selection applies to every track.", r#"{"cmd":"range_all_tracks","on":true}"#),
    s("Layout", "clip", &["op"], "Edit the selection: split (at the playhead, Ctrl+T), remove (Delete) or mute (M).", r#"{"cmd":"clip","op":"split"}"#),
    s("Layout", "kit_view", &["open"], "Show the Kit view (the selected drum track's kit sound; it is the Sound tab, `tone`, for a drum track) or go back to the tab it was opened from.", r#"{"cmd":"kit_view","open":true}"#),
    s("Layout", "fold", &["card", "open?"], "Fold (open false) or open a card in the right-hand column, by its title: track, kit, notes, pads, stage, what changed, recent changes… No OPEN puts it back as it starts. `state` lists the ones changed in layout.card_folds.", r#"{"cmd":"fold","card":"pads","open":true}"#),
    s("Layout", "tone_block", &["block"], "Pick the Tone page's block: io, gate, comp, boost, phaser, pedal, amp, eq, cab, spread, echo, room.", r#"{"cmd":"tone_block","block":"amp"}"#),
    s("Layout", "tone_tab", &["tab"], "Pick the Tone page's tab: chain, front, amp, cab, effects, library.", r#"{"cmd":"tone_tab","tab":"amp"}"#),
    s("Layout", "tone_library", &["tab?", "search?", "starred_only?", "cab_slot?"], "The Tone library: tab (amps, pedals, cabs, tone3000), search text, starred only, cab slot (a or b).", r#"{"cmd":"tone_library","tab":"cabs","cab_slot":"b"}"#),
    s("Layout", "import_list", &["open"], "Show or hide the stem zips in the Import card (opening rescans).", r#"{"cmd":"import_list","open":true}"#),
    s("Layout", "songs", &["open?", "album?", "find?", "add?"], "The Songs panel (Ctrl+O): every album and its songs in order, and, folded away until asked for, the stem zips not imported yet. OPEN false closes it; ALBUM shows that album; ADD true shows the stem zips (false folds them away); FIND shows and narrows them. Opening a song, importing one and arranging albums are song commands: `ctl run` with open_song, next_song, previous_song, import_zip, new_album, rename_album, delete_album, move_song.", r#"{"cmd":"songs","open":true,"album":"My Album"}"#),
    s("Layout", "add_track_form", &["open"], "Open or close the + Track form.", r#"{"cmd":"add_track_form","open":false}"#),
    s("Layout", "song_width", &["px"], "Width of the song area in logical pixels (the divider).", r#"{"cmd":"song_width","px":1200}"#),
    s("Layout", "snap", &["to"], "What dragged borders snap to: bar, beat, eighth, sixteenth or off.", r#"{"cmd":"snap","to":"beat"}"#),
    // Transport
    s("Transport", "play", &[], "Start playback from the playhead (Space).", r#"{"cmd":"play"}"#),
    s("Transport", "stop", &[], "Stop playback or recording.", r#"{"cmd":"stop"}"#),
    s("Transport", "record", &[], "The Record button: shows Record and starts (or stops) recording on the armed track (R).", r#"{"cmd":"record"}"#),
    s("Transport", "locate", &["at"], "Move the playhead to a bar or position (0 is the very start, Home).", r#"{"cmd":"locate","at":"Verse 2"}"#),
    s("Transport", "prev_section", &[], "The start of this section, or the one before (←).", r#"{"cmd":"prev_section"}"#),
    s("Transport", "next_section", &[], "The next section (→).", r#"{"cmd":"next_section"}"#),
    s("Transport", "click", &["on?"], "Metronome on or off; no argument toggles (C).", r#"{"cmd":"click","on":false}"#),
    s("Transport", "repeat", &["on?"], "Repeat on or off; no argument toggles. On: a song that reaches its end plays again from the beginning. Off: it goes back to the beginning and stops.", r#"{"cmd":"repeat","on":true}"#),
    s("Transport", "volume", &["db"], "Aquafire Studio's listening volume in dB (not the mix or bounces).", r#"{"cmd":"volume","db":-6}"#),
    // Headphones
    s("Headphones", "headphones", &["use?", "add?", "remove?", "rename?", "to?"], "Headphone tunings: an EQ for each pair of headphones, on what is heard only (after the master, its meter and the listening volume; never in the mix or a bounce). They belong to the app, not a song. use: listen on these (\"none\": no tuning); add: new headphones with a flat EQ, which are then the ones listened on; remove; rename with to. Part of a name will do when only one has it. app_state's transport.headphones lists them with their bands.", r#"{"cmd":"headphones","use":"Open backs"}"#),
    s("Headphones", "headphone_eq", &["name?", "on?", "preamp_db?", "bands?", "band?", "kind?", "hz?", "db?", "q?", "band_on?", "remove?", "clear?", "fit_preamp?"], "The parametric EQ of headphones NAME (left out: the ones listened on), as set_eq works: up to 20 bands, each low_cut, low_shelf, bell, high_shelf, high_cut or notch at hz (20 to 20000) with db (±24) and q (0.1 to 20). band is 1 for the first and one past the last adds one; bands replaces them all; band_on turns one off and keeps it; remove takes band out; clear takes all out. on false plays the headphones as they are and keeps the tuning (to compare). preamp_db is the level out of the EQ: boosts need it turned down by as much, and fit_preamp true sets it so the highest point of the curve is at full level. over_full_level_db in the reply says how far a tuning is over.", r#"{"cmd":"headphone_eq","band":1,"kind":"bell","hz":3200,"db":-4,"q":2}"#),
    s("Headphones", "headphone_file", &["name?", "read?", "write?"], "Read a tuning from, or write it to, an Equalizer APO text file (a Preamp line and Filter lines: PK, LS/LSC, HS/HSC, LP/LPQ, HP/HPQ, NO; the form headphone corrections are published in). read: into headphones NAME, made when there are none of that name (no name: the file's). write: NAME's, or the ones listened on. What a file holds that this EQ has not is left out and said.", r#"{"cmd":"headphone_file","name":"Closed backs","write":"/tmp/closed-backs.txt"}"#),
    // Settings
    s("Settings", "ui_scale", &["percent"], "UI scale: 100, 125, 150, 175 or 200.", r#"{"cmd":"ui_scale","percent":125}"#),
    s("Settings", "buffer", &["mode", "frames"], "Audio buffer for record (Record and Tone) or playback (everywhere else), in frames.", r#"{"cmd":"buffer","mode":"record","frames":64}"#),
    s("Settings", "output", &["device"], "Playback device (a name or label from app_state's audio.outputs).", r#"{"cmd":"output","device":"Scarlett"}"#),
    s("Settings", "input", &["port"], "Guitar input port (from app_state's audio.inputs). Not while recording.", r#"{"cmd":"input","port":"capture_FL"}"#),
    s("Settings", "reset_glitches", &[], "Reset the glitch (xrun) counter.", r#"{"cmd":"reset_glitches"}"#),
    // Assistant
    s("Assistant", "producer", &["track?"], "Show the Producer tab on one recorded track of the open song (its takes, grades and critiques), or with no track on the whole song (every recorded track side by side). Requests typed there are taken as about that (`state`: producer).", r#"{"cmd":"producer","track":"Rhythm L"}"#),
    s("Assistant", "chat_send", &["text"], "Ask the producer (the assistant), as if typed into the Producer tab. While it is working the message is queued and asked when it finishes (`state`: assistant.queued).", r#"{"cmd":"chat_send","text":"loop the chorus"}"#),
    s("Assistant", "assistant_model", &["model"], "The model the assistant runs on, from the next message: fable (the default, the most capable), opus, sonnet or haiku. Remembered. `state` shows it as assistant.model.", r#"{"cmd":"assistant_model","model":"fable"}"#),
    s("Assistant", "chat_stop", &[], "Stop the assistant's turn. Queued messages go back into the input.", r#"{"cmd":"chat_stop"}"#),
    s("Assistant", "chat_unqueue", &["index?"], "Take a queued message (0 is the next one; none for all) out of the queue and back into the input.", r#"{"cmd":"chat_unqueue","index":0}"#),
    s("Assistant", "chat_open", &["open"], "Show the Producer tab (the grading card and the conversation, over the whole column), or go back to the tab it was opened from.", r#"{"cmd":"chat_open","open":true}"#),
    s("Assistant", "chat_new", &[], "Start a new chat (the old one is archived).", r#"{"cmd":"chat_new"}"#),
    s("Assistant", "chat_undo_last", &[], "Undo the assistant's last turn.", r#"{"cmd":"chat_undo_last"}"#),
    // Bounce
    s("Bounce", "bounce_settings", &["folder?", "format?", "rate?", "range?", "stems?", "dither?", "normalize_db?"], "Change the saved bounce settings (only the fields given).", r#"{"cmd":"bounce_settings","format":"wav24","stems":false}"#),
    s("Bounce", "bounce", &[], "Bounce the mix (or stems) with the saved settings.", r#"{"cmd":"bounce"}"#),
    s("Bounce", "bounce_track", &["track"], "Bounce one track (its card's Bounce button).", r#"{"cmd":"bounce_track","track":"Kit"}"#),
    // Tone library
    s("Tone library", "tone_rescan", &[], "Read the album's captures and IRs again.", r#"{"cmd":"tone_rescan"}"#),
    s("Tone library", "star", &["path"], "Star or unstar a capture or IR (album-relative path, as the library lists it).", r#"{"cmd":"star","path":"captures/amp.nam"}"#),
    s("Tone library", "t3k_sign_in", &[], "Start signing in to TONE3000 (shows a code in the app).", r#"{"cmd":"t3k_sign_in"}"#),
    s("Tone library", "t3k_sign_out", &[], "Sign out of TONE3000.", r#"{"cmd":"t3k_sign_out"}"#),
    s("Tone library", "t3k_search", &["query?", "sort?", "kind?", "page?"], "Search TONE3000: sort downloads|trending|newest|best_match, kind amps|amp_only|full_rig|pedals|cabs.", r#"{"cmd":"t3k_search","query":"mesa mark","kind":"amps"}"#),
    s("Tone library", "t3k_download", &["id", "all?"], "Download a pack from the search results shown (by id); all gets every file.", r#"{"cmd":"t3k_download","id":1234}"#),
    // Drums
    s("Drums", "drum_hit", &["note", "velocity?", "track?"], "Play one drum hit on a drum track (default: the selected one).", r#"{"cmd":"drum_hit","note":38,"velocity":100}"#),
    s("Keys", "key_play", &["note", "velocity?", "ms?", "track?"], "Play one key on a keyboard track (default: the selected one) for ms milliseconds (600). Middle C is 60.", r#"{"cmd":"key_play","note":60,"velocity":100,"ms":800,"track":"Organ"}"#),
    s("Keys", "keys_sounds", &["synth?", "find?", "track?"], "List a synth's sounds (organ, obxf, surge, odin, vitrum; default: the one the selected keyboard track plays). find narrows the list; at most 200 are returned.", r#"{"cmd":"keys_sounds","synth":"obxf","find":"brass"}"#),
    s("Keys", "keys_controls", &["synth?", "track?"], "List a synth's controls: id, name, panel section, range (0 to max), switch positions and default. Set them with set_keys.", r#"{"cmd":"keys_controls","synth":"organ"}"#),
    s("Drums", "drum_window", &["open", "track?"], "Open or close DrumGizmo's own window.", r#"{"cmd":"drum_window","open":false}"#),
    s("Drums", "drum_editor", &["open?", "track?", "grid?", "zoom?", "follow?", "paint?", "used_only?", "bar?"], "The note editor (a drum or keyboard track's notes over the song area; E; note_editor is the same command): open or close it on a track (default: the selected one). A keyboard track shows a column per key, low to high, and notes as long as they are held; app_state's drum_editor.kind says which. and set its grid (1/8, 1/16, 1/32, 1/8T, 1/16T), zoom (pixels per beat, 16–320), follow, paint, used_only (only the drums the track plays) and the bar at the top. The notes themselves are song edits: edit_notes, set_velocity, set_note_length, quantize, straighten, clear_nudges, set_feel, save_pattern, stamp_pattern.", r#"{"cmd":"drum_editor","open":true,"track":"Kit","grid":"1/16","bar":17}"#),
    s("Mix", "volume_line", &["open"], "Edit the selected track's volume line in its lane (the Volume line card's Draw in lane): click adds a point, drag moves one, right-click removes it. The points themselves are set with set_rides and ride_volume; app_state's volume_line says whether it is on.", r#"{"cmd":"volume_line","open":true}"#),
    // Tuner
    s("Tuner", "tuner", &["open"], "Show or hide the tuner (the Tuner button in the title bar; U). While it is open, app_state's tuner gives the note the guitar input is playing, how many cents off it is (+ is sharp) and its pitch in Hz.", r#"{"cmd":"tuner","open":true}"#),
    // Tab
    s("Tab", "tab_view", &["open?", "track?", "zoom?", "follow?", "bar?"], "The Tab view (a guitar track's chords and tablature over the song area, scrolling with the song; T): open or close it on a guitar track (default: the selected one), and set its zoom (pixels per beat, 20–200), follow and the bar at the left. The tab itself is written with the song command set_tab.", r#"{"cmd":"tab_view","open":true,"track":"Guitar"}"#),
    s("Pitch", "pitch_view", &["open?", "track?", "zoom?", "row?", "follow?", "bar?", "low?", "repeat_from?", "repeat_to?", "repeat?"], "The pitch editor (a tuned track's sung notes over the song area: time left to right, a semitone a row; each note a block where it plays, with the pitch as sung, as it plays and as the followed track sings it; opened with Edit notes on the track's Tune card): open or close it on a sung audio track (default: the selected one), and set its zoom (pixels per beat, 20–600), row (pixels per semitone, 10–140), follow, the bar at the left and the lowest pitch shown (\"C3\"). repeat_from and repeat_to (bar numbers, 54.5 is half way through bar 54) set the editor's own repeat: that stretch goes round while the editor is open, and the song's own loop comes back when it ends (repeat=false) or the editor closes. The playhead is moved with locate. Notes are moved with the song command set_tune_note and listed with tune_notes.", r#"{"cmd":"pitch_view","open":true,"track":"Vocal"}"#),
    // Song
    s("Song", "undo", &[], "Undo the last change (Ctrl+Z).", r#"{"cmd":"undo"}"#),
];

/// The table as JSON (the `app_help` tool).
pub fn help() -> Value {
    Value::Array(
        COMMANDS
            .iter()
            .map(|c| json!({ "group": c.group, "cmd": c.name, "args": c.args, "help": c.help, "example": c.example }))
            .collect(),
    )
}

/// `ctl help` as text.
pub fn help_text() -> String {
    let mut out = String::new();
    let mut group = "";
    for c in COMMANDS {
        if c.group != group {
            group = c.group;
            out.push_str(&format!("\n{group}\n"));
        }
        let args: Vec<String> = c.args.iter().map(|a| if let Some(o) = a.strip_suffix('?') { format!("[{o}]") } else { a.to_string() }).collect();
        let sig = format!("{} {}", c.name, args.join(" "));
        out.push_str(&format!("  {:<44} {}\n", sig.trim_end(), c.help));
    }
    out
}

/// Builds a command from CLI words: `name pos1 pos2 key=value …`. Values are JSON when they
/// parse as JSON (numbers, true/false, null), text otherwise.
pub fn from_words(words: &[String]) -> Result<Value, String> {
    let (name, rest) = words.split_first().ok_or("which command? (`aquafire-studio-cli ctl help` lists them)")?;
    let spec = COMMANDS.iter().find(|c| c.name == name.as_str()).ok_or_else(|| {
        let near: Vec<&str> = COMMANDS.iter().map(|c| c.name).filter(|n| n.contains(name.as_str()) || name.contains(n)).collect();
        format!("no app command called {name:?}{}. `aquafire-studio-cli ctl help` lists them; song edits go through `aquafire-studio-cli ctl run`.", if near.is_empty() { String::new() } else { format!(" (did you mean {}?)", near.join(", ")) })
    })?;
    let names: Vec<&str> = spec.args.iter().map(|a| a.trim_end_matches('?')).collect();
    let mut obj = serde_json::Map::new();
    obj.insert("cmd".into(), json!(spec.name));
    let mut pos = 0;
    for w in rest {
        let value = |s: &str| serde_json::from_str::<Value>(s).ok().filter(|v| !v.is_string()).unwrap_or_else(|| json!(s));
        match w.split_once('=') {
            Some((k, v)) if names.contains(&k) => {
                obj.insert(k.into(), value(v));
            }
            _ => {
                let Some(k) = names.get(pos) else {
                    return Err(format!("{name} takes {} argument{}: {}", names.len(), if names.len() == 1 { "" } else { "s" }, if names.is_empty() { "none".into() } else { spec.args.join(" ") }));
                };
                obj.insert((*k).into(), value(w));
                pos += 1;
            }
        }
        while names.get(pos).is_some_and(|k| obj.contains_key(*k)) {
            pos += 1;
        }
    }
    for a in spec.args.iter().filter(|a| !a.ends_with('?')) {
        if !obj.contains_key(*a) {
            return Err(format!("{name} needs {a}: {}", spec.help));
        }
    }
    Ok(Value::Object(obj))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_examples_name_their_command() {
        let mut seen = std::collections::HashSet::new();
        for c in COMMANDS {
            assert!(seen.insert(c.name), "{} twice", c.name);
            let v: Value = serde_json::from_str(c.example).unwrap();
            assert_eq!(v["cmd"], c.name);
            for k in v.as_object().unwrap().keys().filter(|k| *k != "cmd") {
                assert!(c.args.iter().any(|a| a.trim_end_matches('?') == k), "{}: {k} is not listed", c.name);
            }
        }
    }

    #[test]
    fn words_become_commands() {
        let w = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        assert_eq!(from_words(&w("mode tone")).unwrap(), json!({ "cmd": "mode", "mode": "tone" }));
        assert_eq!(from_words(&w("select Guitar 33 to=41")).unwrap(), json!({ "cmd": "select", "track": "Guitar", "from": 33, "to": 41 }));
        assert_eq!(from_words(&w("locate Verse")).unwrap(), json!({ "cmd": "locate", "at": "Verse" }));
        assert_eq!(from_words(&w("click false")).unwrap(), json!({ "cmd": "click", "on": false }));
        assert!(from_words(&w("mode")).unwrap_err().contains("needs mode"));
        assert!(from_words(&w("frob")).is_err());
        assert!(from_words(&w("stop now")).is_err());
    }
}

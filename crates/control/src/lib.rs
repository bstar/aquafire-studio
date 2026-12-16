//! Aquafire Studio control: the assistant's way in.
//!
//! The running app (or `aquafire-studio-cli ask`) listens on a Unix socket. The assistant's CLI starts
//! `aquafire-studio mcp --socket PATH`, a small stdio [MCP](https://modelcontextprotocol.io) server that
//! forwards each tool call to that socket, so the assistant changes the song through the same
//! [`aquafire_studio_engine::Command`]s the buttons use, sees every result, and can check its work:
//!
//! ```text
//! claude ──stdio/JSON-RPC──▶ aquafire-studio mcp ──socket/JSON lines──▶ Aquafire Studio (engine)
//! ```
//!
//! Tools: `song_state`, `run_commands`, `resolve_positions`, `undo` (see [`tools`]), and the
//! app's own `app_state`, `app_command`, `app_help` (see [`ui`]); `aquafire-studio-cli ctl` sends the
//! same calls, so everything the app does can be done from the command line.
//! Socket protocol: one JSON object per line each way, `{"tool":…,"args":{…}}` →
//! `{"ok":bool,"text":"…"}`.

pub mod ui;

use serde_json::{Value, json};
use aquafire_studio_engine::{Command, Engine, Pos, Who, fmt_bar, resolve_pos};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The command reference: what every command does and how to say positions. Shown to the
/// assistant in its system prompt and in the `run_commands` tool description.
pub const REFERENCE: &str = r#"Commands (JSON objects with a "cmd" field; bars are 1-based, end_bar is exclusive):
- {"cmd":"import_zip","path":P,"album":NAME}   import one of the listed stem zips (use the exact path) as a new song and open it; it joins album NAME (left out: the open song's album). A song already in the library is refused: open it instead
- {"cmd":"open_song","path":P}             open a song: its folder, or just its name ("Second Song"; part of the name will do when only one song has it)
- {"cmd":"next_song"}  {"cmd":"previous_song"}   open the song after / before the open one on its album
- {"cmd":"new_album","name":NAME}  {"cmd":"rename_album","album":NAME,"name":S}  {"cmd":"delete_album","album":NAME}   albums group the songs and put them in order (the state's "albums"); only an empty album can be deleted, songs never are
- {"cmd":"move_song","song":NAME,"album":NAME,"position":N}   put a song on an album (left out: its own) at place N (1 is first; left out: the end). Nothing moves on disk
- {"cmd":"analyze_sync"}                   re-run the drum analysis (tempo grid, bar 1, sections)
- {"cmd":"set_tempo","bpm":N}
- {"cmd":"set_bar1","seconds":N}           where bar 1 starts in the audio
- {"cmd":"set_tempo_section","from":POS,"to":POS,"bpm":N}   a stretch played at another tempo than the song (a free intro, a slower bridge): the click and the ruler follow it there, counting from a first beat at from, so put from on its first downbeat ("0.03s") and to just before the song's own tempo takes over. Bar numbers, sections, loops and the drum grid stay on the song's tempo. It replaces any tempo section it overlaps; at most 8. The state lists them under "tempo_sections"
- {"cmd":"clear_tempo_section","from":POS,"to":POS}   put that stretch back on the song's tempo
- {"cmd":"nudge_bar1","ms":N}              negative is earlier
- {"cmd":"set_gain","track":NAME,"db":N}   0 is unity, -12 is a lot quieter
- {"cmd":"set_pan","track":NAME,"pan":N}   -1 hard left, 0 centre, 1 hard right (0.3 = R30)
- {"cmd":"set_eq","track":NAME,"band":1,"kind":"low_cut","hz":80}   A track's parametric EQ (any track: stems, recorded takes, drum parts), after everything else the track does and before its fader; up to 8 bands. band is the band's number, and one past the last adds a band. kind: low_cut, low_shelf, bell, high_shelf, high_cut, notch; hz 20–20000; db ±24 (bell and shelves); q 0.1–20 (a bell's width, a cut's or shelf's steepness; 0.7 is gentle, 1–2 musical, 6+ surgical); band_on B; "remove":true takes the band out. "on":B switches the whole EQ, "clear":true removes every band, "bands":[{"kind":"bell","hz":250,"db":-3,"q":1.4},…] replaces them all. The track's line in "tracks" lists its bands. It is heard at once while the song plays: the track runs through its stack live (transport.live_tracks) until its copy is made again in the background, about half a second after the last change. A drum part's kit has its own per-drum low/mid/high (set_drum_mix): use this one for the whole kit's sound "gain_db" (±24, no band needed) is the level out of the whole EQ: turn it down by about what the boosts added.
- {"cmd":"set_tape","track":NAME,"on":true,"drive":0.5}   A track's tape machine (any track: guitar, vocal, stems, drum parts, keys): the track printed to analogue tape (the open-source CHOW Tape Model), before its EQ. It adds warmth: soft saturation, rounded peaks, a gentler top, a fuller low end. drive 0–1 (how hard the track hits the tape: 0.5 is a normal level, 0.7+ is thick and squashed); saturation 0–1 (how soon peaks round off); bias 0–1 (0.5 normal; low is gritty and thin on quiet notes, high is clean); speed_ips 7.5, 15 or 30 (30 is clean and open, 15 the classic warm sound, 7.5 dark with a fat low end); warmth 0–1 (how much top end the tape takes away: 0 none, 0.35 default, 1 very dark); wow and flutter 0–1 (slow pitch drift and fast shimmer; keep both under 0.3 unless a worn sound is wanted); hiss 0–1 (tape noise under the track: 0 none, 0.3 barely there at about −65 dB, 0.5 about −57 dB, 1 plainly heard at about −36 dB; a slower speed hisses 3 dB more); mix 0–1; level_db ±12. The loudness is matched to what went in, so only level_db changes level. "reset":true puts the knobs back. The track's line in "tracks" shows it. It is heard at once while the song plays (the track runs through its stack live until its copy is made again; a machine just switched on takes a few seconds to start); a keys part plays through it live too, late by the machine's delay (its bounce is in time).
- {"cmd":"set_mute","track":NAME,"on":B}
- {"cmd":"set_solo","track":NAME,"on":B}
- {"cmd":"set_sections","sections":[{"name":S,"start_bar":N,"end_bar":N,"note":S}, ...]}   replaces ALL sections; no overlaps; cover the song
- {"cmd":"rename_section","from":S,"to":S}
- {"cmd":"rename_song","name":S}  (the title shown everywhere; the folder keeps its name)
- {"cmd":"split_section","at_bar":POS,"name":S}   slice the section holding at_bar in two there (moved to the nearest beat; add "snap":"bar" for the nearest bar line, or "eighth", "sixteenth", "off"); the first part keeps its name, the second is a new section called name (e.g. split Chorus at "Chorus+6 bars" into "Post-Chorus"). Prefer this to set_sections for one change.
- {"cmd":"add_section","at_bar":POS,"name":S}   make a new section out of a stretch that has NO section: it takes everything from the section before at_bar (or the song's first sample) to the section after it (or the song's end). "at_bar":0 is the lead-in before bar 1 (count-in, pickup, noise before the song starts). Fails if at_bar is already inside a section (use split_section there).
- {"cmd":"move_section_edge","name":S,"edge":"start","to_bar":POS}   move a section's start (or "edge":"end": its end, exclusive, i.e. the bar line after its last bar) to another position (moved to the nearest beat unless "snap" says "bar", "eighth", "sixteenth" or "off"; e.g. "to_bar":"Chorus 1-1 beat" starts it a beat early, a pickup); a neighbour sharing that border moves with it. Prefer this to set_sections for one change.
- {"cmd":"delete_section","name":S,"then":THEN}   delete a section; THEN is "merge_previous", "merge_next", "leave_gap" or "close_gap". merge_previous/merge_next: the neighbour takes its bars; leave_gap: the bars stay with no section; close_gap: the bars and their audio are taken out of the song and everything after moves up (only when the user wants the music itself removed). If the user doesn't say, ask which.
- {"cmd":"set_compressor","track":NAME,"on":true,"threshold_db":-18,"ratio":3,"attack_ms":10,"release_ms":150,"makeup_db":3}   A track's own compressor (any track), after its EQ and before its fader: turns the loud parts down so the track sits at one level (a vocal that jumps out, an uneven bass, a clean guitar). threshold_db -40–0 is where it starts, ratio 1–10 how hard, attack_ms 1–100 (slower lets the pick or drum hit through), release_ms 50–1000, makeup_db 0–12 added back after. Only what is given changes. The track's line in "tracks" shows a compressor that is on. Heard at once while the song plays, on a keys part too.
- {"cmd":"set_spread","track":NAME,"percent":40}   How wide a track is made, 0 (as it is) to 100: its sides come up, and a mono sound (a synth patch, a single mic) is given width; left plus right is still the same sound, so it is safe in mono. Any track, MIDI ones too. 20-40 opens a pad or a keyboard up; keep bass, kick and lead vocal at 0.
- {"cmd":"set_gate","track":NAME,"threshold_db":-45,"range_db":15}   A track's gate (any track): turns it down while it is quiet, between its EQ and its compressor, so the room and hiss between phrases are not brought up with the singing. Under threshold_db (peak level there, -80 to -10; -45 at first) the track goes down two dB for each dB under, by range_db at most (3 to 40; 15 at first), so word ends fade and are not cut. Only what is given changes; "on":false takes it off.
- {"cmd":"set_de_esser","track":NAME,"amount_db":8,"freq_hz":6000}   A track's de-esser (audio tracks): turns its "s" and "sh" sounds down, after its compressor and before its echo. Only the sound above freq_hz (3000 to 10000; 6000 at first) is turned down, by up to amount_db (1 to 18; 8 at first), and only while that top is most of the sound, so it does not depend on the track's level and has no threshold. Only what is given changes; "on":false takes it off.
- {"cmd":"set_echo","track":NAME,"beats":0.5,"feedback":0.3,"level_db":-14,"high_cut_hz":4000,"stereo":false}   A track's echo (any track): repeats in time with the song, after its compressor and before its spread and reverb send. "stereo":true sends the repeats from side to side (left first, then right), false down the middle. beats between repeats (0.0625–4: 0.25 a sixteenth, 0.5 an eighth, 0.75 a dotted eighth, 1 a quarter); feedback 0 (one repeat) to 0.9; level_db -40–0 is the first repeat beside the track (-18 just felt, -12 clearly heard); high_cut_hz 500–16000 makes the repeats darker. Only what is given changes; "on":false takes it off.
- {"cmd":"set_send","track":NAME,"db":-12}   How much of a track goes to the song's reverb, dB (-40 to +6; -18 is a hint of space, -10 clearly heard, -4 washed). Leave "db" out to take the track out of the reverb. The reverb sits under the track: it follows the track's fader, mute, solo and volume line. A keys part is heard through it as it plays.
- {"cmd":"set_reverb","kind":"hall","decay_s":2.2,"predelay_ms":25,"tone":0.5,"level_db":0}   The song's one reverb, which every track's send feeds, so they sit in the same room. kind: room, plate, hall, chamber, gated; decay_s 0.2–8; predelay_ms 0–120 (more keeps a vocal up front); tone 0 dark … 1 bright; level_db -24–+12 is its return level for all sends at once. Only what is given changes. "reverb" in the state shows it.
- {"cmd":"ride_volume","track":NAME,"from":POS,"to":POS,"from_db":0,"to_db":-60}   One move on a track's volume line (automation), on top of its fader, leaving the rest of the line as it was: the level goes in a straight line from from_db (left out: the level it has there) to to_db between the two positions, and holds after. A fade out is to_db -60 (-60 or lower is silence); a fade in is "from_db":-60,"to_db":0; a part pulled down for a section is the same level at both ends, then a second one to bring it back. Levels -60 to +12 dB.
- {"cmd":"ride_send","track":NAME,"from":POS,"to":POS,"from_db":0,"to_db":12}   A reverb swell on an audio track that has a reverb send: how much of it goes to the song's reverb moves in a straight line from from_db (left out: what it is there) to to_db between the two positions, and holds after. The dB are on top of the track's send: 0 is the send as set, +6 to +12 a clear swell, up to +24; -60 shuts the send (a line that dries up). To bring it back, a second one with the levels reversed. The track's line in "tracks" says when its send moves.
- {"cmd":"set_send_rides","track":NAME,"points":[{"at":POS,"db":0},{"at":POS,"db":12}]}   A track's whole send line: the points replace every one it had; "points":[] makes the send steady again.
- {"cmd":"set_rides","track":NAME,"points":[{"at":POS,"db":0},{"at":POS,"db":-6}]}   A track's whole volume line: the points replace every one it had; "points":[] clears it. Between points the level moves in a straight line, before the first and after the last it holds. The track's line in "tracks" says how many points it has; the song file's tracks[].strip.rides lists them.
- {"cmd":"set_master_gain","db":N}       master level; default -6 dB of headroom (the stems sum above 0 dBFS)
- The master section shapes the WHOLE mix (playback and a bounce of the mix; not single tracks or stems), in this order: Master EQ, compressor, master level, limiter. The Master EQ is set_eq with "track":"master" (same bands as a track's EQ: a low_cut at 30 Hz, a high_shelf for air, a bell to take out mud). {"cmd":"set_master_compressor","on":true,"threshold_db":-18,"ratio":2,"attack_ms":30,"release_ms":200,"makeup_db":2}   the compressor ("glue": evens out loud and quiet parts): threshold_db -40–0 is where it starts, ratio 1–10 how hard, attack_ms 1–100 (slower lets drum hits through), release_ms 50–1000, makeup_db 0–12 added back after; aim for 1–3 dB of "compressing_db" in the loud parts; only what is given changes. {"cmd":"set_master_limiter","on":true,"push_db":4,"ceiling_db":-1,"release_ms":150}   the limiter: push_db 0–18 turns the mix up into the ceiling (louder; more than about 4 dB of limiting starts to sound squashed), ceiling_db -6–0 is the loudest the output gets, release_ms 20–1000; only what is given changes. "master" in the state shows all of it, with "loudness_lufs" (the last 3 s while playing) and "limiting_db".
- {"cmd":"set_click","on":B}  {"cmd":"set_click_gain","db":N}
- {"cmd":"set_loop","start_bar":N,"end_bar":N}   (N may be fractional: 16.75 is beat 4 of bar 16 in 4/4)  {"cmd":"loop_section","name":S}  {"cmd":"loop_section","name":S,"to":S} (several sections: from one through the other, with all between)  {"cmd":"clear_loop"}
- {"cmd":"locate","bar":POS}  {"cmd":"play"}  {"cmd":"stop"}


Tracks, merging and bouncing (Aquafire Studio CAN do all of this; the musician also has these on the Track card, opened by clicking a track name, and the Bounce card in Mix mode):
- {"cmd":"tune","track":"Vocal","to":"Lead Vocals","amount":100,"key":"A minor","on":true}   pitch correction for a sung track: it plays with each note moved to where the "to" track sings it (the same part in tune, any octave: the vocal stem, which can stay muted), keeping the singer's vibrato, slides and timing. Only track is needed: "to" is then the stem it replaces or the only sung stem, amount 100 (0-100: how much of the way). "key" is optional: where "to" sings nothing near, notes go to that key's nearest note ("" for none; without it, to the nearest of the notes "to" sings anywhere in the song). "on":false turns it off. Says how much of the singing followed and how far off it was. New takes are tuned as they are recorded; with only the track it tunes what plays now again
- {"cmd":"tune_notes","track":"Vocal","from":POS,"to":POS}   lists a tuned track's sung notes there (the whole song without from/to): each note's bars from–to, the pitch it was sung on → the pitch it plays on, what the followed track sings there, and whether it was set by hand. Changes nothing. Use it to find the note someone says is off before moving it
- {"cmd":"set_tune_note","track":"Vocal","from":POS,"to":POS,"pitch":"A3"}   puts what a tuned track sings from..to on a pitch by hand, over what the tuning decided: "A3", "C#4 +20" (20 cents above) or a MIDI number. The stretch is moved as one, so vibrato and slides stay; use a note's own from and to as tune_notes gives them (part of a note cuts it there). Without "pitch" the stretch goes back to the tuning; with only the track every note set by hand does. The pitch editor (pitch_view) is the same by mouse
- {"cmd":"harmonize","track":"Vocal","steps":2,"key":"A minor","name":"Vocal high"}   a harmony voice for a sung track, as a NEW track right after it: the track's audio as it plays (before its stack) is sung again at another pitch, keeping the voice's character; breaths and consonants stay as they are. steps: scale steps away in the song's key (2 a third above, the default; -2 a third below; 4 a fifth above; -3 a fourth below; 7 / -7 an octave). key: leave it out to use the key heard from the song's instruments (the answer says which; give it when that is wrong). Or "semitones":N for a fixed distance whatever the key. The new track copies the track's tape, EQ, compressor, echo and reverb send and sits 6 dB under it; it is a track like any other (level, pan, spread, delete). Made from the track as it is now: after a new take, delete the harmony and make it again.
- harmonize sings a SECOND VOICE by default (each held note takes the chord's note: a fourth where the third is not in the chord; sung in tune, a moment after the line, in a lighter or darker voice of its own); "parallel":true on harmonize, or "voice":false on set_harmony, gives an exact copy the same distance away instead, and "voice":true on set_harmony turns an older harmony into a second voice
- {"cmd":"set_harmony","track":"Vocal harmony","steps":-2,"key":"E minor","from":POS,"to":POS,"silent":false,"whole":false}   change what a harmony track (one harmonize made) sings, and sing it again from its track as it is now; its level, pan, stack and place stay. Every field but track is optional. Without from/to: steps (or semitones) and key are the whole harmony's. With from and to: only that stretch sings steps, or nothing with "silent":true (a harmony only in the choruses: silence the verses). "whole":true forgets the stretches. Nothing but track: sung again as it was (after a new take or an edit to the line).
- {"cmd":"merge_tracks","tracks":["Keyboard","Synth"],"name":"Keys + Synth","keep_originals":false}   combine two or more tracks into ONE new track: their clips, fades, levels and pan are rendered (bounced) into a new audio file, audio/<name> (merged).wav, and a new track plays it in the first track's place. Mute and solo are ignored. The originals are removed (keep_originals true keeps them, muted, for comparing). One undo step brings everything back. This is the answer to "merge", "combine", "join", "bounce down", "consolidate", "make X and Y one track", "glue the guitars together". Pick a short name from the parts ("Keys + Synth", "Guitars", "Vocals") unless the musician gives one. The new track starts at 0 dB, centre (the levels are already in the audio).
- {"cmd":"bounce","range":"song","stems":false,"format":"flac24","rate":44100,"normalize_db":-1}   export a file: the mix through the master and limiter (or, with stems true, each audible track as its own file in a "<song> stems" folder) into the folder the musician chose; "bounce" in the state shows that folder and the saved settings. range "song" or "loop"; format "wav16", "wav24", "wav32f", "flac16", "flac24", "mp3_320" or "mp3_v0"; rate 44100 or 48000; normalize_db -1 or -0.3 peaks the file there (leave it out to keep the level as mixed). Give only what the musician asked for; anything left out uses the saved settings. If "bounce.folder" is null, it fails: ask them to pick a folder on the Bounce card in Mix mode (you can't choose one). It takes a few seconds; reply with the file it wrote. "Export", "render", "mixdown", "make an MP3" all mean bounce. Merging tracks inside the song is merge_tracks, not bounce.
- {"cmd":"duplicate_track","track":NAME,"name":S,"settings_only":false}   A copy of a track right after it, in the same group: everything (clips, takes, notes, level, pan, tone, tape, EQ, kit or synth), or with "settings_only":true an empty track of the same kind with the same settings and nothing recorded (for a second guitar with the same sound, say). "name" is optional ("<name> 2"). One undo step.
- {"cmd":"rename_track","track":NAME,"name":S}  {"cmd":"delete_track","track":NAME}   undoable; deleting leaves the audio file on disk
- {"cmd":"move_track","track":S,"before":S}   move a track to just before another (leave out "before": to the end). It never groups: a grouped track only changes place inside its group, an ungrouped one never lands inside a group.
- {"cmd":"group_tracks","tracks":["Gtr L","Gtr R"],"group":"Guitars"}   put tracks in a group (a folder, like a bus): it is made if no group has that name, otherwise they join it. Grouped tracks sit side by side under one header with its own mute, solo, level and pan, which act on all of them on top of each track's own. "Group", "put in a folder", "bus these", "make a guitars group" all mean this. Use the role for the name ("Guitars", "Vocals", "Drums") unless given one. A track is in one group at most.
- {"cmd":"ungroup_tracks","tracks":["Gtr R"]}   take tracks out of their group (the group goes when it is empty)
- {"cmd":"set_group","group":"Guitars","db":-3}   change a group; give only what changes: "name" (rename), "db" (group level, added to each track's), "pan" (−1…+1, a balance on the group), "mute", "solo" (a soloed group plays all its tracks), "folded" (true shows the group as one column)
- {"cmd":"group_stack","group":"Guitars","from":"Rhythm L"}   give the group a stack (guitar tone, tape, EQ, compressor): each of its audio tracks runs through the group's stack first, then its own. It is moved up from "from" (default: the group's first audio track), which keeps none of its own; the other tracks' own tape, EQ and compressor are removed too unless "keep_own":true. Level, pan, volume line and reverb send stay each track's. "on":false takes the stack off the group (a track with nothing of its own gets a copy). Use this for doubled guitars that should sound the same. To change a group's stack, give the group's name as "track" to set_tape, set_eq and set_compressor; its tone is the tone of its recorded tracks (track_tone any of them, then set_tone). The state lists each group's "stack", "track_stacks" (each audio track's own and the group whose stack it runs through first) and "stack_warnings" (a track that doubles what its group's stack does).
- {"cmd":"copy_stack","from":"Rhythm L","to":"Lead"}   copy a stack from a track or group to another track or group; the copy is the target's own from then on. Refused when it would put the same stack on a track and on its group (it would run twice); the answer says what a track then doubles (two tape machines).
- {"cmd":"set_track_input","track":"Vocals","input":2}   which interface input a track made here records, as it is (a microphone or a line, no guitar tone on it): 1, 2, …; null is the guitar input through the tone. A track added with kind "vocal" starts on input 2. arm the track and that input is the one heard (set_monitor) and recorded; record then makes takes as for a guitar.
- {"cmd":"own_tone","track":"Rhythm R"}   under a group stack with a tone, give this one track its own copy of the group's tone: its amp, spread, echo, reverb and the rest are then set for it alone (track_tone it, then set_tone), in place of the group's tone; the group's tape, EQ and compressor still run after it. clear_track_tone takes it back to the group's tone.
- {"cmd":"clear_stack","track":"Rhythm R"}   remove a track's own tape, EQ and compressor (in a group with a stack it then plays through the group's alone)
- {"cmd":"save_stack","from":"Guitars","name":"Rhythm wall"}   save a track's or group's stack under a name in the album, for any song. The state's "stacks" lists the saved ones.
- {"cmd":"load_stack","name":"Rhythm wall","to":"Lead"}   put a saved stack on a track or group (refused like copy_stack when it would run twice)
- {"cmd":"delete_stack","name":"Rhythm wall"}   delete a saved stack
- {"cmd":"delete_group","group":"Guitars"}   remove the group; its tracks stay, with their own settings. "groups" in the state lists the groups, their tracks and settings.
When "selection" names a track ("the track X (its card is open)"), "this track" or "it" means that track; "the group X" means that group.
Practice (these apply only while the Practice tab is showing, "practice.active" in the state; they are settings saved with the song, not undo steps):
- {"cmd":"set_loop_gap","beats":N}   N beats of click (0–16, 0 = none) after each pass of a loop before it starts again, so there is a moment to get ready for the next take or try. Practice and Record. A count-in with each_pass true takes its place. While recording, those beats are recorded as the start of the next take (a slide or pick-up into the first note is kept), and so are the same beats at the end of the first count-in.
- {"cmd":"set_count_in","bars":N,"each_pass":B}   N bars of click (0–4, 0 = off) before playback starts; each_pass true also counts in before every loop pass (leave it out to keep it)
- {"cmd":"set_practice_part","track":NAME}        the part the musician is learning or replacing ("none" for none)
- {"cmd":"set_part_level","db":N}                 that part's level while practising: -60 mutes it, -12 dims it, 0 is as mixed
- {"cmd":"compare_part","on":B}                   A/B: on plays the part at its mix level to hear how it goes, off dims it again
- {"cmd":"compare_kit","on":B,"without":"room"}   Kit A/B: on plays the drum kits untouched (none of the Kit view's changes), off your kit sound again; with without, on takes out only that one change (a key from the state's drums.track.changes: mic:NAME, part:NAME, room, overheads, bus, reverb) to hear what it does; not saved
- {"cmd":"set_speed","percent":N}                 50–100; slows the song without changing its pitch (the click follows)
"Help me learn the chorus guitar" is: set_practice_part guitar, set_part_level -60 (or -12 to keep a guide), loop_section, and a count-in if none is set. If the user isn't in Practice, say these take effect on the Practice tab.

Guitar tone (no song needed; "tone" in the state shows the current tone, what loaded, and the album's saved tones, amp captures and cab IRs; tone changes save at once and are not undo steps). Chain: input → boost → pedal capture → amp capture → gate → EQ → cab (IR A/B blend) → output → delay, reverb.
- {"cmd":"set_tone","path":P,"value":V}       one setting; P is e.g. "amp.input_db" (drive into the amp), "amp.output_db", "amp.level" ("normalized" default, "raw", "calibrated"), "gate.threshold_db" (-100..-20), "gate.on", "compressor.on", "compressor.threshold_db" (-60..0, lower = more sustain), "compressor.ratio" (1..20), "compressor.attack_ms", "compressor.release_ms", "compressor.level_db" (make-up), "compressor.blend" (0 dry..1, parallel), "boost.on", "boost.level_db", "boost.tight_hz" (low cut before the amp), "boost.mid_db", "phaser.on", "phaser.rate_hz" (0.01..10), "phaser.depth" (0..1), "phaser.feedback" (0..0.9), "phaser.mix" (0.5 classic), "eq.on", the chain's EQ after the amp and before the cab, a parametric EQ of up to 8 bands like a track's: "eq.N" with value {"kind":"bell","hz":2500,"db":-4,"q":2} sets band N (any of kind, hz, db, q, on; kinds low_cut, low_shelf, bell, high_shelf, high_cut, notch; one past the last adds a band; value "remove" takes it out), "eq.N.hz|db|q|kind|on" one setting of it, "eq.bands" with a list replaces them all; "eq.gain_db" (±24) is the level out of the EQ; the amp knobs "eq.bass_db|mid_db|treble_db", "eq.mid_hz", "eq.low_cut_hz", "eq.high_cut_hz" move the first low shelf, bell, high shelf, low cut and high cut (adding it if there is none); "tone" in the state shows the bands, "cab.on", "cab.blend" (0 = A, 1 = B), "spread.on" (analog spreader: makes the mono guitar wide stereo; short drifting analog-delay copies added on the left, subtracted on the right; plain guitar in mono), "spread.width" (0 mono..1 widest), "spread.time_ms" (5..40), "spread.drift" (0..1, pitch drift of the copies), "spread.tone_hz" (1500..12000, how dark the copies are), "delay.on", "delay.beats" (0.75 = dotted eighth, synced to the song tempo), "delay.feedback", "delay.mix", "reverb.on", "reverb.size", "reverb.mix", "input_db", "output_db"
- {"cmd":"load_capture","slot":"amp"|"pedal","path":P}   a .nam file from "tone.amps" ("none" empties the slot)
- {"cmd":"load_cab","slot":"a"|"b","path":P}             a .wav IR from "tone.cabs" ("none" empties it). If "tone.amp_includes_cab" is true, suggest cab.on false.
- {"cmd":"track_tone","track":NAME}  {"cmd":"clear_track_tone","track":NAME}   each track recorded here keeps its own tone: track_tone makes that track's tone the one in use (picking or arming the track in the app does it too); from the first tone change after that the settings are saved on that track and no other track or saved tone changes; "track":null goes back to the shared tone; clear_track_tone drops the track's own settings. Takes are not printed: each keeps the clean guitar and plays it through its track's tone, so a tone change reaches every take on the track and is heard at once: until the takes are made again in the background (transport.retoning_tracks) the track plays its clean guitar through the tone live (transport.live_tracks, which also lists drum tracks playing a changed kit mix live and tracks playing a changed stack live). The state's transport.tone_track says whose tone is in use.
- {"cmd":"open_tone","name":S}  {"cmd":"new_tone","name":S,"copy":B}  {"cmd":"rename_tone","name":S}   saved tones (the state lists them); new_tone with copy true is "Save as": the current tone under a new name, which becomes the open one (do this before big changes so the user can go back)
- {"cmd":"set_monitor","on":B,"db":N}        hear the guitar through the tone
- {"cmd":"set_interface_level","dbu":N}      the interface's level at 0 dBFS (Scarlett instrument input at minimum gain ≈ +12); calibrated captures then hear the guitar as hard as the real amp did
Describe tone moves in player's terms ("more drive", "tighter low end", "less fizz": lower eq.high_cut_hz or eq.treble_db; "a honk at 800 Hz" or "a whistle": a narrow bell cut or a notch as a new band of the tone's EQ) and keep steps small (2–3 dB).

Editing audio (like Logic's regions). Each track plays clips: pieces of its file on the timeline. "track" may be "all" where noted. The state lists edited tracks under "clips"; a track not listed plays its whole file.

Positions (POS below, and "bar" in locate) are a bar number or a text position, so you never need to do tempo maths:
- a bar, fractional allowed: 33, 33.5 (halfway through bar 33; in 4/4 that is beat 3)
- a section by name: "Chorus 1" (its first downbeat), "Chorus 1 end" (where it ends, i.e. the next section's start)
- a time in the audio: "83.5s", "1:23.5"; "song end"
- plus or minus offsets in s, ms, bars or beats: "Chorus 1+2s", "Verse 2+1 bar", "Chorus 1 end-4 beats", "bar 33+500ms"
Use the user's own words: "two seconds into the first chorus" is "Chorus 1+2s"; "the last bar of the bridge" starts at "Bridge end-1 bar". Section names must match the state's "sections".
- {"cmd":"split_clip","track":NAME,"bar":POS}                       cut a clip in two (track may be "all")
- {"cmd":"compare_bars","from_bar":1,"to_bar":17,"track":NAME}   MEASURES which bars are the same music (default: the first 16 bars of the pitched stems together; at most 32; 1.00 = the same, under 0.5 = different) and how each track opens the song (silent, comes in later, or at full level from the first sample). Changes nothing. Use it to find a phrase's length, a repeat, or a bar that can stand in for a missing one
- {"cmd":"insert_bars","at_bar":POS,"bars":N,"copy_from":POS}       make the song N bars longer at at_bar on EVERY track (audio, drum notes, tab, takes and sections after it move later); with copy_from the new bars are a copy of what plays from there (as numbered before the edit), without it they are empty. Use it to put back an opening bar that was cut off, or to repeat a phrase. Before bar 1 (at_bar "0s") it makes the lead-in longer: bar 1 is still the same music.
- {"cmd":"remove_time","from":POS,"to":POS}       take that stretch out of EVERY track (the opposite of insert_bars): what follows moves up, sections shrink or move with it; time before bar 1 ("0s" to 1) just shortens the lead-in; a join in mid-song is a 5 ms crossfade. One undo step
- {"cmd":"slip_audio","at":POS,"ms":N}       on EVERY track, what sounds from at on moves N ms later (negative: earlier); bar lines, sections and tab stay. For a recording that jumps against its own tempo part-way through. Later: the audio before at plays on through the gap, so put at in a quiet moment about 50 ms before a hit ("59.5s"). One undo step
- {"cmd":"cut_region","track":NAME,"start_bar":POS,"end_bar":POS}   remove the audio in that range, leaving silence (track may be "all")
- {"cmd":"mute_region","track":NAME,"start_bar":POS,"end_bar":POS,"on":B}   silence a range but keep the clip on the lane (track may be "all")
- {"cmd":"trim_clip","track":NAME,"at_bar":POS,"start_bar":POS,"end_bar":POS}   move the edges of the clip playing at at_bar; leave out start_bar or end_bar to keep that edge
- {"cmd":"set_fades","track":NAME,"at_bar":POS,"fade_in_ms":N,"fade_out_ms":N}   fades at the edges of the clip at at_bar; give either or both; 0 removes
- {"cmd":"fade","track":NAME,"direction":"out","from":POS,"to":POS,"silent_until":POS}   fade out ANYWHERE and clip out what follows: full level at from, silent at to, and the audio after it CUT (removed from the lane, like a clipped region) up to silent_until. Leave silent_until out to clip to the end of the section the fade is in; give "song end" only if the user wants the part gone for the rest of the song. Splits the clip for you; no cut_region needed afterwards (track may be "all")
- {"cmd":"fade","track":NAME,"direction":"in","from":POS,"to":POS,"silent_from":POS}     fade in anywhere: the audio from silent_from (default: the section's start) up to from is cut, then it rises from silence at from to full level at to
- {"cmd":"set_clip_gain","track":NAME,"at_bar":POS,"db":N}
- {"cmd":"delete_clip","track":NAME,"at_bar":POS}                      a recorded piece goes with every take of its recording that no other piece still plays (the Delete key; undo brings them back)
- {"cmd":"restore_track","track":NAME}                              throw away all clip edits on a track: the whole file plays again (track may be "all")
- {"cmd":"add_track","name":NAME,"kind":"guitar"|"bass"|"vocal"|"drums"|"keys"|"synth"|"surge"|"odin"|"vitrum"}   Record: a new empty track at the right, armed ("drums" is a MIDI drum track playing a DrumGizmo kit; "keys" a keyboard track playing the tonewheel organ; "synth" one playing the OB-Xf polysynth; "surge" one playing Surge XT; "odin" one playing Odin 2; "vitrum" one playing Vitrum, the app's own singing-glass synth)
- {"cmd":"set_keys","track":NAME,"synth":"organ"|"obxf"|"surge"|"odin"|"vitrum","sound":NAME,"set":{"upper.drawbar8":6,"rotary.speed-preset":2},"reset":false}   Keys: what a keyboard track plays; every field but track is optional. sound: one of the synth's sounds (part of a name finds it; the app command keys_sounds lists them). set: its controls by id (keys_controls lists them: the organ's nine drawbars 0–8, percussion, vibrato, rotary speaker 0 slow / 1 stop / 2 fast, overdrive, reverb, swell; the OB-Xf's panel 0–1; Vitrum's 0–1: richness, damping, body, brilliance, smoothness, beating, motion.rate, motion.depth, drift, warmth, tube, tape, width, reverb, attack, release, level, pan). A new synth or sound drops the controls set before; reset puts them back to the sound's own. Its notes are written, read in and recorded like a drum track's (edit_notes with stop_s as the note's length, import_midi keeps the file's lengths)
- {"cmd":"set_kit","track":NAME,"kit":KIT}                         Drums: the DrumGizmo kit a drum track plays, by name ("CrocellKit") or drumkit XML path; kits live in the kits folder of the library
- {"cmd":"save_keys_preset","track":NAME,"name":"Soft glass"}   Keys: save what a keyboard track plays (synth, sound and every control moved) as a named keyboard preset, shared by the album's songs; the same name again overwrites it (not for Surge XT and Odin 2, whose settings are in their own windows)
- {"cmd":"open_keys_preset","track":NAME,"name":"Soft glass"}   Keys: a saved keyboard preset onto a keyboard track, in this or any other song of the album (the app state lists them under keys.presets)
- {"cmd":"delete_keys_preset","name":"Soft glass"}   Keys: remove a saved keyboard preset
- {"cmd":"save_kit_profile","track":NAME,"name":"Tight rock"}   Drums: save a drum track's kit (and its version) with its whole mix as a named kit profile, shared by the album's songs; the same name again overwrites it
- {"cmd":"open_kit_profile","track":NAME,"name":"Tight rock"}   Drums: a saved kit profile's kit and mix onto a drum track (the state's track line names the profile it uses)
- {"cmd":"rename_kit_profile","from":"Tight rock","to":"Verse kit"}   Drums: rename a saved kit profile
- {"cmd":"set_drum_mix","track":NAME,"part":"kick","level":3,"low":0,"mid":-4,"high":6}   Drums: one drum's level and EQ on a drum track, dB (0 = the kit's own mix, -24..24); part is kick, snare, toms, cymbals, overheads or room; give only what changes. Bands: kick 60 Hz / 400 Hz / 4.5 kHz (the click), snare 200 Hz / 900 Hz / 5 kHz (the crack), toms 100/500/4k, cymbals and overheads 300/2k/8k, room 120/800/6k. the track line in the state lists any drum mix settings
- {"cmd":"set_drum_shape","track":NAME,"part":"snare","attack":6,"sustain":-3,"ring_hz":400,"ring_db":-9,"send":3,"gate":0.6,"squeeze":0.4}   Drums: how one drum's hits are shaped (part as for set_drum_mix). attack: the front of each hit, dB (-12..12; up = more crack/click). sustain: the ring after it, dB (-12..12; up = longer and fatter, down = tight and dry). ring_hz/ring_db: a narrow band (60..12000 Hz, -24..12 dB) to cut a ringing overtone or bring out a tone. send: more or less of it to the reverb, dB. squeeze: 0 off .. 1, a compressor on that drum alone (evens its hits out and fills out their body; its level is made up, so set the level separately; 0.3–0.5 is firm, 0.8+ is an effect; with a lot of it lower sustain if the ring gets long). gate: 0 off .. 1, shuts the drum's close mics between its own hits so other drums' spill stays out (use on kick and toms before boosting their highs). Give only what changes
- {"cmd":"set_kit_mic","track":NAME,"mic":"SnareBottom","level":4,"mute":false,"solo":false,"flip":false,"pan":0.3,"model":"sm57","distance":-0.5,"position":0.8}   Drums: one microphone of the kit by channel name (CrocellKit: AmbLeft, AmbRight, OHLeft, OHRight, OHCenter, Hihat, Ride, SnareTop, SnareBottom, Tom1, Tom2, FTom1, FTom2, KDrumInside, KDrumOutside). level in dB on top of the kit's own balance (-60..12); flip turns its polarity over; pan is -1 left .. 1 right (2 puts it back at the kit's own place). model: the microphone it sounds like, laid over the recording: sm57 (Shure SM57), md421 (Sennheiser MD 421), e604 (Sennheiser e604), beta52 (Shure Beta 52A), d112 (AKG D112), re20 (Electro-Voice RE20), u47fet (Neumann U 47 fet), u87 (Neumann U 87), c414 (AKG C414), km184 (Neumann KM 184), c451 (AKG C451), r121 (Royer R-121), coles4038 (Coles 4038), or kit for the kit's own. SnareBottom is the wires (sizzle), SnareTop the stick and shell; KDrumInside the beater click, KDrumOutside the boom; OH* the cymbals and the kit's air; Amb* the room. Place: distance -1 as near as it goes … 0 the kit's own … 1 as far (close mics 2–40 cm: near is fatter with more hit, far thinner and softer; overheads' height 0.6–2 m: low is bright dry cymbals, high the whole kit; room mics stand where set_kit_bus room_m says) and position -1 the middle of the head (thud and stick) … 0 the kit's own … 1 the edge (ring). These are models over the kit's recordings, level-matched
- {"cmd":"set_kit_bus","track":NAME,"drive":0,"smash":0,"room_m":0,"width":1,"room_size":"large"}   Drums: the whole kit: drive (saturation on top of the kit's own, dB, -12 clean and peaky … +6 dense; lower it to let the drums' attack through), smash (parallel compression under the kit, -24..12 dB), room_m (room mics 0..12 m further back), width (overheads 0 mono … 1); room_m also makes the room darker, softer and quieter; room_size (own, small, medium, large) puts a room of that size around the room mics. The Room part's level (set_drum_mix part room) and the room mics' faders are real dB
- {"cmd":"reset_kit_mix","track":NAME,"part":"snare"}   Drums: one drum's level, EQ and shape back to the kit's own; or "change":"mic:SnareTop" for one change from the state's drums.track.changes (mic:NAME, part:NAME, room, overheads, bus, reverb); with neither: every drum, mic and the bus (the reverb stays)
- {"cmd":"kit_setup","track":NAME,"setup":"big_room"}   Drums: a whole-kit setup in one step (mics, where they stand, room, balance, bus; the reverb stays; undo brings the old mix back): tight_dry (close, gated, no room), modern_metal (clicky kick, cracking snare, bright low overheads, medium room, more smash), big_room (mics pulled back, large far room turned up), garage (ribbon overheads, small room up, driven), three_mics (two overheads and the kick). The state's drums.track.changes then lists what it did
- {"cmd":"kit_focus","track":NAME,"part":"snare","on":true,"solo":false}   Drums: Focus, the way to hear what a kit change does (song stopped): one drum's own short phrase loops alone, the same hits every pass, through the mix as it was (before) and as it is (now). part: kick, snare, toms, cymbals, overheads, room (overheads and room play a groove of the whole kit); or "mic":"SnareTop" for the drum that mic is on. solo true plays only that part's own mics (with mic: only that mic), raised so they can be heard (use it for overheads and room, which the close mics cover, and for any mic the report says the others cover). Before is the mix at the moment Focus starts; on false ends it. The state's drums.report then says what a change did: verdict clear, slight or none (can't be heard), the bands that moved, and the reason when it can't be heard; drums.track.mics[].share is each mic's level against its drum's whole sound in dB (under -20 is barely heard: changing that mic does next to nothing, say so instead of changing it). Make the change after kit_focus, then read the report before telling the musician what it did
- {"cmd":"kit_listen","to":"before","match":true}   Drums: what Focus plays: before, now, or difference (only what the change added and took away); match true plays now as loud as before so louder is not mistaken for better. Give only what changes
- {"cmd":"kit_mark"}   Drums: Before becomes the kit mix as it is now, so the next change is compared with this
- {"cmd":"compare_kit","on":B,"before":true}   Drums, while the song plays: on plays the kit with the Before mix (from kit_focus or kit_mark), off the mix now again; live, so not the same hits each pass; not saved
- {"cmd":"set_drum_reverb","track":NAME,"kind":"plate","amount":0.3,"decay_s":1.6,"predelay_ms":15,"tone":0.5}   Drums: a reverb on the kit, fed mostly by the snare and toms (a little kick, overheads and cymbals). kind: room (small live room, ~0.8 s), plate (bright classic snare plate, ~1.6 s), hall (big and long, ~2.8 s), chamber (~1.3 s, bright), gated (the 80s gated snare; decay_s is the gate time, ~0.3 s). Picking a kind also sets its usual decay and pre-delay unless you give them. amount 0 off … 1 a lot (0.2–0.35 is usual), decay 0.2–8 s, predelay 0–100 ms, tone 0 dark … 1 bright. Give only what changes
- {"cmd":"transcribe_drums","from":NAME,"track":NAME,"ride":[[9,16]],"humanize":true,"even":true,"from_bar":N,"to_bar":N}   Drums: listens to a drum recording (the audio track "from", e.g. the Drums stem) and writes what it hears onto a drum track: kick, snare and floor tom timed as they were played, hats, ride and crashes on the sixteenths. ride: the bars where the cymbal is the ride, as [first,last] pairs (left out: decided from how the cymbals ring; [] for hats throughout). humanize and even default to true. from_bar..to_bar redoes only those bars; the notes there are replaced. The recording is heard as the song plays it, so time cut out of it or slipped is followed. The reply says what was found
- {"cmd":"match_sound","track":NAME,"recording":NAME,"from_bar":N,"to_bar":N}   MEASURES an audio track, through its tuning, tape, EQ, compressor and de-esser as they are now (no echo, reverb, fader or pan), against a recording of the same part (another audio track as recorded: a sung take against the vocal stem it replaces). Changes nothing. Only where both sound: level, loud over quiet moments, peak over level, how hard the "s" sounds are, the noise floor while the other is silent, and the tone in 16 bands from 90 Hz to 16 kHz (each band against that sound's own level, and the difference: + means the track has more there). Then the same for the track untouched, which says what the take is before any of it.
- {"cmd":"match_kit","track":NAME,"recording":NAME,"from_bar":N,"to_bar":N}   Drums: MEASURES the drum track's kit, through its mix as it is now, against a drum recording of the same part (an audio track, e.g. the Drums stem). Changes nothing. Per drum, on its clean hits: level, peak, how late, right-left place, hit-to-hit spread, the level in five time slices of the hit (0-3, 3-20, 20-60, 60-120, 120-230 ms), the hit's shape in each, and the spectrum in 14 bands on the hit and in the tail. For the whole kit: loudness, peak, how dense it is (loud minus quiet 50 ms pieces), width, long-term spectrum, loudness per section. Every dB figure is the kit minus the recording: + means the kit has more. This is how a kit is matched to a recording: measure, change ONE thing, measure again. Right after a note or kit change it may say the part is still being rendered: ask again. from_bar/to_bar optional
- {"cmd":"drum_chart","track":NAME,"from_bar":N,"to_bar":N,"recording":NAME}   Drums: the drum track's notes as text, one row per kind of drum, one column per sixteenth (8 bars from from_bar by default, 32 at most). With recording (an audio track), what is heard in it is shown under each bar to compare. Changes nothing
- {"cmd":"import_midi","track":NAME,"path":FILE,"at_bar":N,"replace":true}   Drums: a MIDI file's notes onto a drum track, its beats on the song's beat grid from bar number at_bar (default 1); replace (default true) clears the notes in that span first. Relative paths are from the song folder
- {"cmd":"set_tab","track":NAME,"key":"C major","tuning":["E2","A2","D3","G3","B3","E4"],"capo":0,"summary":"…","chords":[{"bar":1,"name":"C5"},{"bar":2.5,"name":"G5"}],"parts":[{"name":"Rhythm","notes":[{"bar":1,"string":5,"fret":3,"beats":0.5,"how":"PM"}]}],"from_bar":N,"to_bar":N}   Tab: write a guitar track's tablature, the musician's reading aid (Tab view; nothing in it plays). Only what you give changes. bar is a bar number with a fraction (17.5 = beat 3 of bar 17 in 4/4; a sixteenth is 0.0625); a chord lasts until the next. string 1 is the highest string, 6 the lowest of a six-string; fret 0 is open; beats is how long the note rings; how is h (hammer-on), p (pull-off), / (slide), b (bend), ~ (vibrato), x (dead note) or PM (palm mute). A stem often holds more than one guitar: give each its own part ("Rhythm", "Lead"). With from_bar/to_bar the chords and the notes of the parts you give are replaced in those bars only, so write a long song a section at a time; without them they replace everything. summary: what you found and how sure you are, a few lines. The state's "tabs" shows each track's key, tuning and chords by section
- {"cmd":"clear_tab","track":NAME}   Tab: remove a track's tablature
- {"cmd":"clear_notes","track":NAME,"from_bar":N,"to_bar":N}   Drums: remove a drum track's notes in those bars (bar numbers) (all of them with neither)
- {"cmd":"edit_notes","track":NAME,"remove":[{"bar":17.5,"key":38}],"add":[{"bar":17.75,"key":38,"vel":90,"nudge_ms":0,"stop_s":0}]}   Drums: write and remove hits on a drum track. bar is a bar number with a fraction (17.5 = beat 3 of bar 17 in 4/4; a sixteenth is 0.0625), key the drum's MIDI note (36 kick, 38 snare, 42 closed hat, 46 open hat, 44 pedal, toms as the kit has them: CrocellKit 48 and 47 rack, 43 and 41 floor; a note the kit has no drum on is refused, 51 ride, 49/57 crashes; app_state's layout.drum_editor.drums lists the kit's), vel 1–127 (default 100), nudge_ms how far off the grid this one hit is played (a flam, a dragged fill; default 0), stop_s how many seconds after the hit a hand stops the drum (a grabbed crash before a break; default 0 = rings out; DrumGizmo kits only, the fade takes about half a second). Moving a hit is remove + add in one command. Write notes on the grid: the feel makes them human
- {"cmd":"set_velocity","track":NAME,"notes":[{"bar":17.5,"key":38}],"by":-20}   Drums: how hard hits are played: vel sets it (1–127), by adds to it (ghost notes are about 30–50, accents 110+)
- {"cmd":"set_feel","track":NAME,"preset":"live"}   Drums: how the written notes are played; the notes never change. preset: machine (exactly as written), tight (metal), live (rock), laid_back, shuffle. Or parts of it: amount 0–1 (the whole feel), swing 0–1 on swing_on eighth|sixteenth, wander_ms (the kit drifting around the beat over bars), loose_ms (each hit's scatter), dynamics 0–1, and kick_ms, snare_ms, hats_ms, toms_ms, cymbals_ms (behind the beat +, ahead −); seed N is another take of the same feel
- {"cmd":"straighten","track":NAME,"grid":"auto","from_bar":N,"to_bar":N}   Drums: writes the notes on the grid (auto: sixteenths, or a thirty-second or triplet where closer; or 1/8, 1/16, 1/32) and keeps what was left over as each note's nudge, so nothing sounds different (the whole track with no bars)
- {"cmd":"quantize","track":NAME,"grid":"1/16","strength":1,"lengths":false,"from_bar":N,"to_bar":N}   Drums and keys: moves the notes onto the grid for real, so they play exactly in time (straighten keeps them sounding where they were; this does not). grid 1/4, 1/8, 1/16 (default), 1/32, 1/8T, 1/16T; strength 0–1 (1 all the way, 0.5 half way: tighter but still played by hand); "lengths":true also rounds how long a keyboard's notes are held to whole steps; the whole track with no bars. For a part played on a keyboard that is a little off, try strength 0.5 first.
- {"cmd":"set_note_length","track":NAME,"notes":[{"bar":17.5,"key":60}],"beats":2}   Keys: how long the named notes are held, in beats (key is the MIDI note: 60 is middle C, C4). To write keyboard notes use edit_notes on the keys track: key is the pitch and "len_s" (the same field as stop_s) how many seconds it is held (a beat is 60 / bpm seconds; left out: half a beat). The app command note_editor opens the track's notes on screen.
- {"cmd":"clear_nudges","track":NAME,"from_bar":N,"to_bar":N}   Drums: removes the nudges, so every note plays exactly where it is written (then the feel is the only thing moving it)
- {"cmd":"save_pattern","track":NAME,"name":"Verse beat","from_bar":17,"bars":2}   Drums: saves the notes written in those bars as a pattern for every song of the album (app_state's drums.patterns lists them)
- {"cmd":"stamp_pattern","track":NAME,"name":"Verse beat","at_bar":33,"times":4,"replace":true}   Drums: writes a saved pattern from bar at_bar, times over (default 1); replace (default true) clears those bars first, false layers it on top
- {"cmd":"delete_pattern","name":"Verse beat"}   Drums: removes a saved pattern
- {"cmd":"export_midi","track":NAME,"path":"kit.mid","from_bar":N,"to_bar":N}   Drums: writes the track's written notes (no feel) as a MIDI file; relative paths are from the song folder
- {"cmd":"arm","track":NAME}                                       Record: the track Record records onto (one at a time; null disarms)
- {"cmd":"record"}                                                 Record: start recording the armed track after the count-in (with a loop: from the loop start, every pass a take; without: from the playhead until stop). Again stops. The musician plays, so only start it when they ask. What is played in the last bar of the count-in is kept (coming in early: a slide or a pickup into the first note); the take's clip starts where that playing starts, else where the pass does. A pass from the song's first sample has no room for it: {"cmd":"insert_bars","at_bar":"0s","bars":1} puts an empty bar at the top first
- {"cmd":"pick_take","track":NAME,"take":N}                        Record: take N plays where it was recorded ("record" in song_state lists the takes)
- {"cmd":"delete_take","track":NAME,"take":N}                      Record: remove take N (undo brings it back)
- {"cmd":"listen_take","track":NAME,"take":N}                      Record: play take N on its own, once
- {"cmd":"set_reference","track":NAME,"to":NAME}   Producer: links a recorded track to the stem it replaces (to: the stem's name), the reference its takes are graded against (null unlinks). "grades" in song_state shows the link
- {"cmd":"grade_track","track":NAME,"take":N}   Producer: grades the takes of a recorded track against its reference (all of them, or take N) and keeps the grades on the track. Per take: a score out of 100; timing (ms behind or ahead of the reference on the whole, how far it moves around that, the share of half bars within 25 ms; a guitar's clean signal is what is timed, where it was kept); for an instrument, how alike the notes are per beat (differences are marked as possible slips and never scored: the player's own reading of the part is not a fault); for a voice, pitch (cents sharp or flat on the whole, the share of singing within 35 cents; an octave apart counts as the same note). It also leaves marks on the track's lane at the bars to listen to again (early, late, uneven, missed, notes, sharp, flat, pitch) and names the best take of each recording run. With no reference linked it uses the only stem of the track's kind. Not undone; grading again replaces the grades. Takes about a second per take of a whole song
- {"cmd":"dismiss_mark","track":NAME,"bar":N,"kind":"late","reason":"laid back on purpose"}   Producer: dismisses the critiques at bar N of a graded track as not faults (all there, or one kind), with the musician's reason. Nothing of that sort is held against any take of the track over those bars from then on, the scores are measured again without them, and the reasons are listed by grade_track: read them as what the musician wants this part to be. "restore":true counts them again
Pick the fade by what the user wants: "fade the vocal out two seconds into Chorus 1" is fade out from "Chorus 1+2s" to the end of a fade length (2–4 s unless they give one, e.g. to "Chorus 1+5s"); "fade it and clip it", "fade and cut the rest" or "get rid of the tail" all mean one fade command: it already clips. "The rest" means the rest of that section unless the user says the song; the part comes back in later sections. Use "levels" to check where the part plays again and say so ("the vocal comes back at Verse 2, bar 65"). Use set_fades only to shape the existing edges of a clip. A fade can't span a gap or an existing split; split work into one fade per clip if it must. Fades go to silence; there is no partial volume ride yet (say so if asked to "duck" or "bring down" a part over time, and offer a fade or set_clip_gain on a split-out piece instead).
Cuts and splits get a tiny automatic declick, so they never pop; use set_fades for audible fades. To "clip out" a part (e.g. the original guitar in bars 33–40), use cut_region; to keep it for later, use mute_region. After a cut, add short fades (10–50 ms) only if asked or if the cut lands mid-note.

You can't hear the audio or see the screen, but song_state has "levels": each track's waveform as text, one character per beat, 8 bars per line, as it plays now (after edits). Read it like the lanes on screen: dots are gaps, digits are loudness ("level_legend" explains the scale). Use it to find where a part enters, stops, gets loud or quiet, and to put cuts, fades and section boundaries on the right beat. Point to bars and beats from it when you explain what you see.

When naming sections (Intro, Verse 1, Pre-Chorus, Chorus, Solo, Bridge, Breakdown, Outro…), use the per-phrase "activity": the lead vocal marks verses and choruses, choruses usually add backing vocals and synth, a long stretch with guitar and drums but no vocal in the middle of the song is usually the guitar solo. Section boundaries fall on 4- or 8-bar phrases. Keep the note short ("backing vocals + synth")."#;

/// MCP tool definitions (`tools/list`).
pub fn tools() -> Value {
    json!([
        {
            "name": "song_state",
            "description": "The open song as Aquafire Studio has it right now: tempo, bar 1, bar count, tracks (gain, mute, solo), sections, clip edits, loop, playhead, what the musician has selected, recent changes (who made them), the stem zips that can be imported and the album's songs. With levels (default true) it adds every track's per-beat loudness map and the per-phrase activity, which is how you 'see' the audio. Call it before changing anything, and again afterwards if you need to check more than run_commands reports.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "levels": { "type": "boolean", "description": "Include the per-beat level maps and per-phrase activity (large). Default true." }
                }
            }
        },
        {
            "name": "run_commands",
            "description": format!("Runs Aquafire Studio commands in order, exactly as if the musician pressed the buttons. Each one is undoable and shows in Recent changes as the assistant's. Stops at the first command that fails (later ones are skipped and listed). Returns what each command did or why it failed, then the song afterwards (sections, clips, tracks, loop) so you can check the result matches the request.\n\n{REFERENCE}"),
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
            "name": "app_state",
            "description": "What Aquafire Studio shows right now, apart from the song: the mode tab, which track or group card is open, the lane selection, the Tone page's block and library, transport (playing, recording, playhead, click, volume), theme, UI scale, audio devices and buffers, layout sizes, the assistant chat, bounce settings and TONE3000 results.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "app_command",
            "description": format!("Does one thing in the app that isn't a song edit, exactly as the button would: switch the mode tab, open a track's card, select in the lanes, change the Tone page's block, theme, volume, buffers, bounce, and so on. Song edits go through run_commands. Don't start playback or recording unless the musician asked.\n\n{}", ui::help_text()),
            "inputSchema": {
                "type": "object",
                "properties": { "cmd": { "type": "string", "description": "The command's name; its arguments go alongside." } },
                "required": ["cmd"]
            }
        },
        {
            "name": "notes",
            "description": "Written notes kept with the music, as Markdown files: how a part was made, what was tried and what worked, settings worth reusing, what the musician prefers. They are your memory between conversations. \"library\" notes are for every song (the folder notes/ in the library); a song's notes are in its own folder. list: every note's name, where it is and its first line. read: one note's text. write: saves a note (replaces one of the same name). append: adds to the end of a note. Read the notes that bear on a job before you start it, and write down anything you learned that the next conversation will need.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["list", "read", "write", "append"] },
                    "where": { "type": "string", "description": "\"library\", or a song's name. Default: the open song." },
                    "name": { "type": "string", "description": "The note's name (its file name without .md)." },
                    "text": { "type": "string", "description": "For write and append." }
                },
                "required": ["action"]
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
        "tempo_sections": s.tempo_sections.iter().map(|r| json!({ "from_s": r.from_s, "to_s": r.to_s, "bpm": r.bpm, "beats": ((r.to_s - r.from_s) / r.beat_s() * 10.0).round() / 10.0 })).collect::<Vec<_>>(),
        "bars": s.bar_count(),
        "length_s": (s.length_s * 100.0).round() / 100.0,
        "tracks": sum.as_ref().map(|x| x.tracks.clone()).unwrap_or_default(),
        "groups": s.groups.iter().map(|g| json!({ "name": g.name, "tracks": s.members(g.id).map(|t| t.name.clone()).collect::<Vec<_>>(), "db": g.gain_db, "pan": aquafire_studio_model::pan_label(g.pan), "mute": g.mute, "solo": g.solo, "folded": g.folded, "stack": g.stack.as_ref().map(|k| k.summary()) })).collect::<Vec<_>>(),
        "track_stacks": s.tracks.iter().filter(|t| t.midi.is_none()).map(|t| json!({ "track": t.name, "own": aquafire_studio_model::Stack::of(t).summary(), "group_stack": s.stack_of(t).map(|_| s.group_of(t).map(|g| g.name.clone())) })).collect::<Vec<_>>(),
        "stack_warnings": s.stack_warnings().into_iter().map(|(_, w)| w).collect::<Vec<_>>(),
        "stacks": aquafire_studio_model::StackPreset::list(e.album_dir()).into_iter().map(|p| json!({ "name": p.name, "has": p.stack.summary() })).collect::<Vec<_>>(),
        "sections": s.sections.iter().map(|x| json!({ "name": x.name, "start_bar": x.start_bar, "end_bar": x.end_bar, "span": x.span(s.beats_per_bar), "note": x.note })).collect::<Vec<_>>(),
        "clips": sum.as_ref().map(|x| x.clips.clone()).unwrap_or_default(),
        "loop_bars": e.loop_bars(),
        "click": s.click.enabled,
        "click_db": s.click.gain_db,
        "master_db": s.master_db,
        "master": json!({
            "db": s.master_db,
            "eq": if s.master.eq.bands.is_empty() { "flat".to_string() } else { format!("{}: {}", s.master.eq.summary(), s.master.eq.bands.iter().enumerate().map(|(i, b)| format!("{} {} {:.0} Hz{} Q {:.1}{}", i + 1, format!("{:?}", b.kind).to_lowercase(), b.hz, if b.kind.has_gain() { format!(" {:+.1} dB", b.db) } else { String::new() }, b.q, if b.on { "" } else { " (off)" })).collect::<Vec<_>>().join("; ")) },
            "compressor": s.master.compressor,
            "limiter": s.master.limiter,
            "loudness_lufs": e.transport().lufs().filter(|v| *v > -69.0 && e.transport().playing()).map(|v| (v * 10.0).round() / 10.0),
        }),
        "reverb": s.reverb.summary(),
        "practice": sum.as_ref().map(|x| serde_json::to_value(&x.practice).unwrap_or_default()),
        "record": serde_json::to_value(e.record_summary()).unwrap_or_default(),
        "grades": s.tracks.iter().filter(|t| t.reference.is_some() || !t.grades.is_empty()).map(|t| json!({
            "track": t.name,
            "reference": t.reference.and_then(|r| s.track(r)).map(|r| r.name.clone()),
            "takes": t.grades.iter().map(|g| json!({ "take": t.take(g.take).map(|k| k.number), "plays": t.picked(g.take), "summary": g.summary(), "open_marks": g.marks.iter().filter(|m| m.dismissed.is_none()).count() })).collect::<Vec<_>>(),
            "dismissed": t.dismissed.iter().map(|d| json!({ "bars": format!("{}–{}", s.s_to_bar(d.t_s).floor(), s.s_to_bar(d.end_s - 1e-6).floor()), "kind": d.kind.label(), "reason": d.reason })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "tabs": s.tracks.iter().filter_map(|t| t.tab.as_ref().map(|tab| json!({
            "track": t.name,
            "key": tab.key,
            "tuning": tab.tuning.iter().map(|m| aquafire_studio_model::tab::pitch_name(*m)).collect::<Vec<_>>(),
            "capo": tab.capo,
            "summary": tab.summary,
            "parts": tab.parts.iter().map(|p| format!("{}: {} notes", p.name, p.notes.len())).collect::<Vec<_>>(),
            "chords": if s.sections.is_empty() { vec![tab.chord_line(1, s.bar_count() + 1)] } else { s.sections.iter().map(|x| format!("{} (bars {}–{}): {}", x.name, x.start_bar, x.end_bar - 1.0, tab.chord_line(x.start_bar.round() as u32, x.end_bar.round() as u32))).collect() },
        }))).collect::<Vec<_>>(),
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
    let b = aquafire_studio_engine::bounce::Options::load(e.album_dir());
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
    let lib = e.library();
    let here = e.song_folder();
    v["album"] = json!(here.as_deref().and_then(|f| lib.album_of(f)).map(|a| a.name.clone()));
    v["albums"] = json!(lib.albums.iter().map(|a| json!({
        "name": a.name,
        "songs": a.songs.iter().enumerate().map(|(i, s)| {
            let info = aquafire_studio_engine::albums::song_info(e.album_dir(), s).unwrap_or_default();
            json!({ "number": i + 1, "name": s, "open": here.as_deref() == Some(s.as_str()), "bpm": info.bpm, "length_s": info.length_s, "tracks": info.tracks })
        }).collect::<Vec<_>>(),
    })).collect::<Vec<_>>());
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
            .map_err(|err| format!("not a Aquafire Studio command: {err}"))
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

/// The names of the library's song folders.
fn song_folders(e: &Engine) -> Vec<String> {
    e.library().folders(e.album_dir()).iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect()
}

/// The folder a `notes` call means: the library's `notes/`, or a song's own folder.
fn notes_dir(e: &Engine, place: Option<&str>) -> Result<(String, std::path::PathBuf), String> {
    match place.map(str::trim).filter(|w| !w.is_empty()) {
        Some(w) if w.eq_ignore_ascii_case("library") => Ok(("library".into(), e.album_dir().join("notes"))),
        Some(w) => {
            let songs = song_folders(e);
            let folder = songs.iter().find(|f| f.eq_ignore_ascii_case(w)).ok_or_else(|| format!("no song called {w} (songs: {})", songs.join(", ")))?;
            Ok((folder.clone(), e.album_dir().join(folder)))
        }
        None => {
            let d = e.song_dir().ok_or("no song is open: say where (\"library\" or a song's name)")?;
            Ok((d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), d.to_path_buf()))
        }
    }
}

fn note_names(dir: &std::path::Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|x| x == "md"))
        .map(|f| {
            let first = std::fs::read_to_string(f.path()).ok().and_then(|t| t.lines().find(|l| !l.trim().is_empty()).map(|l| l.trim_start_matches('#').trim().chars().take(160).collect())).unwrap_or_default();
            (f.path().file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), first)
        })
        .collect();
    out.sort();
    out
}

/// The `notes` tool: Markdown notes in the library and the song folders.
fn notes(e: &Engine, args: &Value) -> Result<Value, String> {
    const MAX: usize = 200_000;
    let action = args.get("action").and_then(Value::as_str).unwrap_or("list");
    let place = args.get("where").and_then(Value::as_str);
    if action == "list" && place.is_none() {
        // Everything: the library's notes and every song's.
        let mut all = vec![("library".to_string(), e.album_dir().join("notes"))];
        all.extend(song_folders(e).into_iter().map(|f| (f.clone(), e.album_dir().join(f))));
        let list: Vec<Value> = all.iter().flat_map(|(w, d)| note_names(d).into_iter().map(move |(n, first)| json!({ "where": w, "name": n, "first_line": first }))).collect();
        return Ok(json!({ "notes": list }));
    }
    let (place, dir) = notes_dir(e, place)?;
    if action == "list" {
        return Ok(json!({ "notes": note_names(&dir).into_iter().map(|(n, first)| json!({ "where": place, "name": n, "first_line": first })).collect::<Vec<_>>() }));
    }
    let name = args.get("name").and_then(Value::as_str).map(|n| n.trim().trim_end_matches(".md").trim()).filter(|n| !n.is_empty()).ok_or("notes needs \"name\"")?;
    if name.contains(['/', '\\']) || name.starts_with('.') || name.len() > 120 {
        return Err("a note's name is a plain file name: no slashes, no leading dot".into());
    }
    let path = dir.join(format!("{name}.md"));
    match action {
        "read" => {
            let text = std::fs::read_to_string(&path).map_err(|_| format!("no note called {name} in {place} (notes there: {})", note_names(&dir).into_iter().map(|n| n.0).collect::<Vec<_>>().join(", ")))?;
            let cut = text.len() > MAX;
            Ok(json!({ "where": place, "name": name, "text": text.chars().take(MAX).collect::<String>(), "cut_short": cut }))
        }
        "write" | "append" => {
            let text = args.get("text").and_then(Value::as_str).filter(|t| !t.trim().is_empty()).ok_or("notes needs \"text\"")?;
            let old = std::fs::read_to_string(&path).unwrap_or_default();
            let new = if action == "append" && !old.is_empty() { format!("{}\n\n{}\n", old.trim_end(), text.trim_end()) } else { format!("{}\n", text.trim_end()) };
            if new.len() > MAX {
                return Err(format!("that note would be over {MAX} characters: start another"));
            }
            std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &new)).map_err(|err| format!("{}: {err}", path.display()))?;
            Ok(json!({ "saved": path.display().to_string(), "characters": new.len() }))
        }
        other => Err(format!("notes action is list, read, write or append, not {other}")),
    }
}

/// Runs one tool on the engine. `Ok` is the tool's JSON result, `Err` a message for the assistant.
pub fn call(e: &mut Engine, tool: &str, args: &Value, extra: &Extra) -> Result<Value, String> {
    match tool {
        "song_state" => Ok(song_state(e, args, extra)),
        "run_commands" => run_commands(e, args),
        "resolve_positions" => resolve_positions(e, args),
        "undo" => Ok(undo(e, args)),
        "notes" => notes(e, args),
        "app_help" => Ok(ui::help()),
        "app_state" | "app_command" => Err("the app's own commands need the Aquafire Studio window running".into()),
        other => Err(format!("Aquafire Studio has no tool called {other}")),
    }
}

/// `$XDG_RUNTIME_DIR/aquafire-studio/control.sock` (the running app's socket).
pub fn default_socket() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("aquafire-studio").join("control.sock")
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
                log::info!("control call: {tool} {}", short(&args.to_string(), 300));
                // A bug in one call must not take the connection (or the caller's reply) with it.
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| h(tool, &args)))
                    .unwrap_or_else(|_| Err("Aquafire Studio hit a bug running that (see its log); the song is as it was left".into()));
                match r {
                    Ok(v) => json!({ "ok": true, "text": serde_json::to_string_pretty(&v).unwrap_or_default() }),
                    Err(m) => {
                        log::warn!("control call {tool} failed: {}", short(&m, 300));
                        json!({ "ok": false, "text": m })
                    }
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
/// failed or Aquafire Studio could not be reached.
pub fn request(socket: &Path, tool: &str, args: &Value) -> Result<String, String> {
    let mut s = UnixStream::connect(socket).map_err(|e| format!("Aquafire Studio is not reachable at {} ({e}). Is it running?", socket.display()))?;
    writeln!(s, "{}", json!({ "tool": tool, "args": args })).map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&line).map_err(|e| format!("Aquafire Studio sent a bad reply: {e}"))?;
    let text = v.get("text").and_then(Value::as_str).unwrap_or("").to_string();
    if v.get("ok").and_then(Value::as_bool).unwrap_or(false) { Ok(text) } else { Err(text) }
}

const INSTRUCTIONS: &str = "Aquafire Studio's song. Call song_state first, change things only with run_commands, read every result, and check the song afterwards matches what the musician asked.";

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
            "serverInfo": { "name": "aquafire-studio", "version": env!("CARGO_PKG_VERSION") },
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
                    .replace("\"|\"bass\"|\"vocal\"|\"drums\"|\"keys\"|\"synth\"|\"surge\"|\"odin\"|\"vitrum\"", "\"")
                    .replace("\"|\"obxf\"|\"surge\"|\"odin\"|\"vitrum\"", "\"")
                    .replace("\"|\"bass\"|\"vocal\"|\"drums\"", "\"")
                    .replace("\"|\"bass\"|\"vocal\"", "\"")
                    .replace(":KIT", ":\"ShittyKit\"")
                    .replace(":FILE", ":\"beat.mid\"")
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
        let sock = std::env::temp_dir().join(format!("aquafire-studio-test-{}.sock", std::process::id()));
        let init = mcp_reply(&sock, &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } })).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "aquafire-studio");
        assert!(mcp_reply(&sock, &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).is_none());
        let list = mcp_reply(&sock, &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" })).unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["song_state", "run_commands", "resolve_positions", "app_state", "app_command", "notes", "undo"]);
        let call = mcp_reply(&sock, &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "song_state", "arguments": {} } })).unwrap();
        assert_eq!(call["result"]["isError"], true);
    }

    #[test]
    fn socket_round_trip_and_stop_at_first_failure() {
        let sock = std::env::temp_dir().join(format!("aquafire-studio-test-rt-{}.sock", std::process::id()));
        let engine = Arc::new(std::sync::Mutex::new(Engine::new(std::env::temp_dir())));
        let e2 = engine.clone();
        let _srv = serve(&sock, Arc::new(move |tool: &str, args: &Value| call(&mut e2.lock().unwrap(), tool, args, &Extra::default()))).unwrap();
        // No song open: the first command fails and the second is skipped.
        let r = request(&sock, "run_commands", &json!({ "commands": [{ "cmd": "set_tempo", "bpm": 120 }, { "cmd": "play" }] })).unwrap();
        let v: Value = serde_json::from_str(&r).unwrap();
        assert_eq!(v["results"][0]["ok"], false);
        assert_eq!(v["skipped_after_failure"].as_array().unwrap().len(), 1);
        let bad = request(&sock, "run_commands", &json!({ "commands": [{ "cmd": "frobnicate" }] })).unwrap();
        assert!(bad.contains("not a Aquafire Studio command"));
        assert!(request(&sock, "nope", &json!({})).is_err());
    }
}

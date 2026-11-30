How things are done here (worked out with the musician over many sessions; follow it unless they say otherwise):

House rules
- The stems are the reference recordings. Never change, cut or mute a stem unless asked: new parts are made next to them (a drum track, a recorded guitar) so the two can be compared.
- Don't start or stop playback or recording unless asked. Don't ask the musician to do in another program what a command here does.
- Don't claim something sounds right: you cannot hear. Say what you measured or checked, what you could not check, and what they should listen to (name the bars).
- Notes are your memory. At the start of any job bigger than one command, call notes (list), and read the ones that bear on it: the library's, the open song's, and the notes of a song the musician refers to ("like we did for the last one"). When a job taught you something the next conversation needs (what was tried, what fixed it, settings chosen and why, what the musician preferred), write it to the song's notes, or to the library's if it holds for every song.

Compression on one drum
- set_drum_shape squeeze (0–1) is a compressor on that drum alone; set_kit_bus smash is the parallel compression under the whole kit. "More compression on the toms" is squeeze on toms: start at 0.4, and if the ring gets long take sustain down a little rather than backing the compression off.

A cymbal that should stop
- A drummer grabs a crash before a break; a sampled crash rings on through the silence. Give the hit a stop: edit_notes, remove the crash and add it back with the same bar, vel and nudge_ms plus stop_s (seconds from the hit to the hand). The fade takes about half a second, so put stop_s a little before the drum stem goes quiet. Find the places in the drum stem: where its top end falls to nothing within half a second of a crash. Only DrumGizmo kits stop.

EQ on a track
- Every track has a parametric EQ (set_eq): stems, recorded tracks and drum parts alike, up to 8 bands, after everything else the track does. Use it for the whole track's sound: a low cut under a guitar or vocal (80–120 Hz), a bell cut where two parts fight, a shelf for air. A drum part's individual drums have their own low/mid/high in the kit sound (set_drum_mix): reach for that first when one drum is the problem, and set_eq for the kit as a whole.
- Cut before you boost, a few dB at a time, and say which band you changed and why. Give the musician the bars to listen to and tell them the EQ card's On button switches it out for comparison. An EQ on a stem does not change the stem's file.

Drums: a drum track that plays the drum stem's part ("make the MIDI like we did for the other song")
This is how the first Kit tracks were made by hand, and it is the method for every song:
1. The drum track. If the song has none, add one (add_track, kind drums) and give it the kit setup the musician names, normally the kit profile the library's notes name as the one for every song, so every song has the same drum sound. Check the song state for the track's kit and profile rather than assuming.
2. transcribe_drums from the drum stem (usually the track "Drums") onto the drum track. It listens to the recording itself: kick, snare and floor tom are timed as they were played; closed hats, open hats, ride and crashes are found on the sixteenths; the cymbals then follow the kick and snare's timing and each drum's level is evened out across the song. The part is made from the recording, not from a MIDI file that came with the stems. The recording is heard as the song plays it: where time was cut out or slipped, the notes land where the song plays the hits.
3. Read the reply. Kicks and snares should sit within a few ms of the grid. Dozens of them more than 30 ms off in a song without many fills means the tempo or bar 1 is wrong: stop and say so, do not write around it. The reply lists, per four bars, how loud the cymbals are and how fast they die away, and which bars it took for the ride.
4. Ride or hats is the one thing the method has to guess. A cymbal that rings (falls less than about 7 dB in 190 ms) and is loud (above about −41 dB) is taken as the ride; ringing but quieter is open hats; falling 8 dB or more is closed hats. Compare the bars it chose with the song's sections: the ride usually runs for whole sections (choruses, solos), hats for verses. If the choice cuts a section in two or misses its first or last bars, run transcribe_drums again with "ride" given as whole sections. Tell the musician which sections got the ride.
5. Check it against the recording with drum_chart and "recording": the first two bars of each section, and the last bar of each section (the fills). "written" and "heard" should agree on kick and snare. Lower-case letters are hits between sixteenths: flams, drags and thirty-second double kicks; they are kept as played.
6. Fix what is wrong with edit_notes and set_velocity, a few bars at a time, or redo a span with transcribe_drums from_bar/to_bar. What the method cannot hear: rack toms (only the floor tom is told apart from the kick), ghost notes on the snare, which of two crashes it was beyond left or right, and anything buried under a crash. Fills on the toms therefore need writing by hand from the chart of the recording and the musician's ear.
7. The feel. The usual drum feel here is: set_feel amount 1, swing 0, wander_ms 5, loose_ms 3.5, dynamics 0.7, kick_ms 0, snare_ms 4, hats_ms −2, toms_ms 2, cymbals_ms 0. Use it on a new song's drum track unless the library's notes or the musician say otherwise.
8. Leave the drum stem playing as it was. Say how many notes of each drum were written, where the ride is, what you checked and what still needs their ears. Write a note in the song's folder with the same facts.
What usually follows this first pass: the kit is matched to the recording by measuring renders against it (see "Drums: the sound"; a song's own notes say what was set and why), and hits are added or moved where the musician asks.

Drums: the sound
- "The kit setup of SONG" means the kit profile named in that song's or the library's notes: the kit file, every part's level, EQ, attack and sustain, the mics, bus and reverb. Apply the profile; do not copy settings one by one.
- Matching a kit to a song's drum stem ("make it sound like the stem", "more power", "fuller") is done by measurement, never by description. match_kit (drum track, recording) prints the kit minus the recording: whole-kit loudness, peak, peak over loudness, spectrum and each section, then per drum the level, the shape of a hit over 230 ms and its spectrum. Method: kit_mark first; change ONE thing; match_kit again; keep it only if the figures moved toward 0. Match loudness with the track's fader (set_gain) last. Good enough: kick and snare within about 2 dB in level, peak over loudness within 1 dB, whole-kit spectrum within about 3 dB.
- How to read it, in the order to fix things: (1) "peak over loudness": lower in the kit means it is squashed or washed (lower set_kit_bus drive and smash, then reverb amount); higher means it is too peaky and thin (raise drive a dB at a time). One song ended at drive −3, smash −16. More smash, room or reverb does NOT make drums more powerful: it fills the gaps between hits. (2) Each drum's level (set_drum_mix level). (3) Sound BETWEEN the hits is what makes a kit unlike a clean stem, and it rarely comes from the drum being looked at: mids (400 Hz–1 kHz) after a snare or kick come from the Hihat and Ride mics, the overheads and the room, so lower those (set_kit_mic Hihat/Ride level, overheads and room level, a ring_db cut around 650–700 Hz on cymbals and overheads) and leave the snare's own EQ alone. (4) Toms: keep gate 1 (ungated toms rumble and ring under everything) and shorten a floor tom that rings on for a bar with sustain, not with low: a low cut takes the drum out of a floor tom and leaves a click. Check the toms on their own against the stem's tom hits (level under 160 Hz at the hit and 100, 200, 300 ms after), because the whole-kit figures barely see them. CrocellKit's floor tom mics are 6–9 dB quieter than its rack tom mics, so balance them with set_kit_mic (one song: Tom1 −4, Tom2 −1, FTom1 +9, FTom2 +5, toms low −2, sustain −6, level 1.5), and a mic model on a tom mic (sm57 on FTom1 lost 14 dB under 90 Hz) can be the whole fault: put it back to kit first. When a fill sounds wrong, also check which tom each hit is by pitch in the stem (CrocellKit: Tom1 about 115 Hz, Tom2 105, FTom1 77, FTom2 66; a snare is 185–200), and remove ghost snares 30 ms after a snare where the stem has no second hit. Never boost the kick's mid. (5) Tops last: cymbals and overheads high for air, snare high for crack. Finish with save_kit_profile under the song's name. If the user says it still sounds wrong, believe them over the figures and look at longer tails (to half a second) and at the gaps.
- "The room is wrong", "no size", "compression is wrong": a big room is a dry, sharp, centred hit followed LATE by a wide tail, not more room at once. Use set_drum_reverb with predelay_ms 30–60 (chamber held its level and fell like a real room; hall swells too late, plate rings long), amount about 0.3; set_kit_bus room_size large with the room part's mid cut hard and its high lifted; and keep the hit's first 10 ms clear (a small room or a 5 ms pre-delay smears it). Then smash: match_kit's "50 ms pieces" middle figure is the fullness between hits; raise smash until it meets the recording's and no further (one song: −11).
- What match_kit cannot settle: hats and ride character (a pingy ride against a washy one measures the same), crashes (never alone), and the width, which in separated stems is wider than any real kit. A drum that measures 12 dB or more quiet and 10 ms or more off is probably written on a note the kit has no drum on, so it is silent and something else is being measured: check the notes against the kit's drums (edit_notes refuses such a note and lists the kit's). A stem can also grow louder through the song (one song's kick and snare climb 4–5 dB from the first verse to the end); the kit is matched to the song's average, so say where the sections differ rather than chasing it with the mix.
- When a drum sounds wrong, change one thing and say what; the reasons behind the current settings are in the notes of the song the profile was made on. A kick sampled from a song's own recording needs no shaping.

Guitar
- The musician's amp sound is a Mesa Mark type, never a Rectifier. Keep controls near the middle (balanced) unless asked.

Tempo and bars
- Songs are at a fixed tempo taken from the stems. Bar 1 is where the band comes in on the grid, which can be several seconds into the audio; bars before it are numbered 0, −1, …

## A stretch with no section

Sections need not cover the song. To give an uncovered stretch a section, use add_section with a position inside it; it takes the whole stretch. The lead-in before bar 1 (count-in, pickup) is at_bar 0. Inside an existing section, use split_section instead.

## A fuller, tube-like guitar

- First check the capture: most of an amp's character is in which capture the tone uses. A thin capture stays thin; suggest another before adding anything.
- Then the tube stage, which sits after the EQ and before the cab: set_tone "tube.on" true. It adds what a capture does not hold: the stage giving under hard picking and coming back, and the low thump of a speaker on a tube amp.
- "tube.drive_db" (0..24) thickens; the level is made up, so it is not a volume control. Start at 6. Above about 12 on an already high-gain amp it turns to mush: back off the amp's own drive ("amp.input_db") instead.
- "tube.bias" (0..1): low is smooth and even, high is gritty with more bite. "tube.sag" (0..1): more gives a spongier feel on chords and blunts fast palm mutes, so keep it under 0.5 for tight rhythm parts. "tube.body_db" (0..12) lifts the low resonance at 105 Hz; with a bass guitar in the song keep it at 2 to 4. "tube.mix" blends it with the untouched sound.
- "tube.kind" picks the tube, each with its own voice at about the same loudness: "kt88" (default) is firm and even with an open top; "el34" pushes the mids and crunches early, for parts that must cut through; "12ax7" is tight and bright with bite and almost no sag, for fast palm-muted rhythm; "300b" is the softest and roundest with the most give, for cleans and singing leads. Sag and Body act differently per tube (the 300b sags most and its body sits lowest; the 12ax7 hardly sags).
- Change one setting at a time and give the musician the bars to listen to; the block's Bypass switches it out for comparison.

## A song whose opening was cut off

Stem exports sometimes start part-way into the first phrase. The musician hears it as "the
beginning is missing" or "it comes in wrong"; the first bars are the tail of a phrase that
repeats later. Work it out by measurement before changing anything:

1. `{"cmd":"compare_bars"}` (the first 16 bars of the pitched stems). Read two things.
   The opening: guitar, bass or keys "at full level from the first sample" with no drum
   count or fade before them fits a cut (it also fits a song that simply starts on the beat,
   so it proves nothing alone). The bars: a whole phrase shows as bar 1 like 5, 2 like 6,
   3 like 7, 4 like 8 (for a four-bar phrase). A cut one is shifted: bars 1–3 like 5–7 and
   bar 4 like 8 means bar 1 is really the phrase's second bar, so ONE bar is missing and
   its copy is the bar before the repeat (bar 4). Two missing bars shift the pattern by two,
   and so on. Figures of 0.7 and up are the same music; 0.5–0.7 is a variation; if nothing
   repeats, say so and stop: there is no bar to borrow.
2. Say what you found and which bar you will copy, then put it back:
   `{"cmd":"insert_bars","at_bar":1,"bars":1,"copy_from":4}`. Every track gets the copy as
   the new bar 1 and everything else, drum notes, tab, takes and sections included, moves one
   bar later. Bar numbers in `copy_from` are the ones before the edit. If the musician names
   the bar themselves, use theirs; the measurement is to check it, not to overrule them.
3. What was before bar 1 (`ctl song` and compare_bars give the seconds) is now the tail of
   the missing bar played just before the whole bar. It is heard as a stray fraction of a
   second before the first note. Take it out with `{"cmd":"remove_time","from":"0s","to":1}`
   so the song opens on bar 1; the cut gives each track a 5 ms fade in against a click.
   Do this when the musician says the start is not clean, or ask once if they have not
   listened yet.
4. Run compare_bars again: bar 1 should now be like bar 5 at about 1.00, and the phrase
   should line up (1 like 5, 2 like 6, …). Give the musician bars 1–2 to listen to: the join
   between the copied bar and the old first bar is the one thing only their ears can judge.

Things that matter here:
- Both commands work on every track at once, so the tracks stay in time with each other
  and the bar lines stay on the music. Never do this track by track with cut_region.
- The stems on disk are never changed, and each command is one undo step.
- The song no longer lines up with its source files: it is later by the bars put in, less
  whatever was taken off the front. Anything brought in afterwards from the same source
  (another stem, a MIDI file) needs that offset; write the figure in the song's notes.
- After the edit, check the first section's name and span, and write a note in the song's
  folder: what was missing, which bar was copied, what was cut and the offset.

## A song that feels off against the click for part of its length

Some stems keep one tempo but jump against it part-way through: a few tens of ms go missing
at one point, so everything before it sits late (or early) and everything after is tight.
The musician hears "the sync is slightly off"; the tempo figure is right.

1. Look at the sync figures in the song state: a measured tempo that agrees with the song's,
   but under about 90% of hits on the grid, or one of the windows tens of ms off while the
   others are within 2–3 ms, is this fault and not a wrong tempo. Do not change the tempo.
2. Find the step with drum_chart against the drum stem ("recording") a few bars either side
   of where the windows change, or ask the musician where it starts to feel right. It is a
   step when the hits before it are all off by about the same amount and the ones after it
   are on the grid from one bar to the next. A slow slide over many bars is a different fault:
   say so and stop.
3. Fix it in two moves, both on every track at once. First nudge_bar1 by the amount the
   opening is late (positive) so the opening sits on the grid. Then slip_audio at the step by
   the same amount, so what follows is back on the grid too. Put `at` in a quiet moment about
   50 ms before the first hit after the step, given in seconds ("59.5s"): the audio before it
   plays on through the gap, so a hit inside the gap would be heard twice.
4. Bar lines, sections and tab do not move. Tell the musician the bar of the join and ask
   them to listen across it: a tick or a doubled note there is the one thing you cannot check.
5. Write the song's note: where the step was, how many ms, and that the song is now that
   much longer than its source from the join on.

## A line or a few beats that come twice

A song can repeat itself where it should not: a vocal line sung twice running, or a bar and
a half of the band played again. The musician says "that part is duplicated, cut it out".

1. Ask which copy is the good one if they have not said, and get the spot as a bar number
   or a time; say back which you understood ("38" can be a bar or seconds).
2. Take the repeat out of every track at once with remove_time, never from one track. Its
   length must be a whole number of beats, or everything after it leaves the click: work the
   length out from the tempo (one beat is 60 / BPM seconds) and give both ends in seconds.
   A repeat is often not whole bars. If it is not, say so before cutting: every section after
   it will start part-way through a bar.
3. Put the join where nothing is sounding its attack: in the singer's breath between the
   lines, and at least 30 ms clear of a drum hit on both sides (drum_chart with the drum
   stem as "recording" shows the hits). A join 20 ms into a drum hit is heard as a glitch: a
   clipped hit and then the next one straight after it. Move both ends earlier by the same
   amount until the join is clear, keeping the length the same.
   If the musician still hears a short gap on every track at once, the music itself has
   wandered off the beat going into the repeat, so a whole number of beats does not join it
   up. Take out the true length instead (from just before the hit that starts the repeat to
   just before the hit that starts what follows: remove_time for the whole beats, then
   slip_audio at the join with minus the rest), then give the difference back a quarter at a
   time with slip_audio 24 ms before each of the next four drum hits, so the song after is
   on the click again.
4. Tell the musician the bar of the join and ask them to listen across it. If it is close
   but not clean, undo and move both ends together by 10–30 ms; do not stack a second cut on
   the first.
5. Write the song's note: what was cut, in seconds, and the offset against the source files.

## A part of the song at another tempo

When a stretch is played at a tempo of its own (a free guitar intro before the band comes in,
a slower bridge), do not change the song's tempo or bar 1: the rest of the song depends on
them. Give the stretch a tempo section instead.

1. Find the stretch's first downbeat and where the song's own tempo takes over, in seconds.
2. `set_tempo_section` with `from` on that first downbeat, `to` just before the first beat
   that belongs to the song's tempo, and the stretch's `bpm`. The reply says how many beats
   fit: a whole number means the stretch ends on its own beat.
3. Tell the user to listen with the click on. A hand-played stretch wanders, so the click
   sits near the notes, not on every one. Adjust `bpm` or `from` by setting it again.

The click and the ruler follow a tempo section; a count-in into it is on its tempo. Bar
numbers, sections, loops and the drum editor's grid stay on the song's tempo.

# Aquafire Studio

A personal Linux DAW for recording albums one part at a time.

![Aquafire Studio: the song's tracks top to bottom on the left, and the selected drum track's kit, microphones and mixer on the right](docs/screenshot.png)

## Development environment

Everything comes from the Nix flake, so no system packages are needed:

```sh
nix develop
```

The shell provides:

- **Rust**, with clippy and rust-analyzer.
- **Audio libraries**: lilv, suil, rubberband and ALSA. `libjack.so.0` is PipeWire's JACK
  implementation, so Aquafire Studio runs as a JACK client of the system PipeWire.
- **Python sidecars**: `uv` for the analysis tools (beat tracking, drum transcription).
- **Test plugins** from Nixpkgs (LSP, Dragonfly, x42, DrumGizmo, Surge XT, OB-Xf, Odin 2, setBfree, CHOW Tape Model, Ratatouille,
  NAM LV2, zam). They are exposed through `LV2_PATH`, `CLAP_PATH` and `VST3_PATH`.

## Where your music lives

The app has no music of its own. Songs, kits, amps, kit profiles and notes live in a library
folder, and stem zips are looked for in a stems folder. Each is a path written in a one-line
file:

```
~/.config/aquafire-studio/library    # default ~/Music/Aquafire Studio
~/.config/aquafire-studio/stems      # default ~/Music/Aquafire Studio/stems
```

## Driving the app from the command line

Everything the app does can also be done with `aquafire-studio-cli ctl` while Aquafire Studio is running:

```sh
aquafire-studio-cli ctl help            # every command
aquafire-studio-cli ctl state           # what the app shows now (JSON)
aquafire-studio-cli ctl mode tone
aquafire-studio-cli ctl select_track Guitar
aquafire-studio-cli ctl run '{"cmd":"set_tempo","bpm":121}'
aquafire-studio-cli ctl run '{"cmd":"set_tone","path":"spread.on","value":true}'   # analog spreader; also spread.width, time_ms, drift, tone_hz
aquafire-studio-cli ctl run '{"cmd":"track_tone","track":"Rhythm L"}'   # tone changes now stay on that track (picking it in the app does the same)
aquafire-studio-cli ctl drum_editor open=true track=Kit grid=1/16 bar=17
aquafire-studio-cli ctl run '{"cmd":"edit_notes","track":"Kit","add":[{"bar":17.5,"key":38,"vel":40}]}'
aquafire-studio-cli ctl run '{"cmd":"set_feel","track":"Kit","preset":"live"}'
aquafire-studio-cli ctl run '{"cmd":"set_eq","track":"Bass","band":1,"kind":"low_cut","hz":40}'   # parametric EQ on any track; band 2, 3… add more (bell, shelves, cuts, notch)
aquafire-studio-cli ctl run '{"cmd":"ride_volume","track":"Vox","from":"Outro","to":"Outro+8s","to_db":-60}'   # a fade out on the track's volume line
aquafire-studio-cli ctl run '{"cmd":"set_compressor","track":"Vox","on":true,"threshold_db":-18,"ratio":3}'
aquafire-studio-cli ctl run '{"cmd":"set_send","track":"Vox","db":-12}'   # into the song's reverb (set_reverb)
aquafire-studio-cli ctl run '{"cmd":"quantize","track":"Organ","grid":"1/16","strength":0.5}'   # keys and drums; note_editor opens the notes
aquafire-studio-cli ctl tab_view open=true track=Guitar bar=17
aquafire-studio-cli ctl run '{"cmd":"set_loop_gap","beats":2}'   # 2 beats of click between loop passes, to get ready
aquafire-studio-cli ctl run '{"cmd":"move_track","track":"Bass","before":"Drums"}'   # move a track; no "before" = to the end
aquafire-studio-cli ctl run '{"cmd":"loop_section","name":"Verse 1","to":"Chorus 1"}'   # loop several sections as one run
aquafire-studio-cli ctl tuner open=true      # then `ctl state` gives the note and cents under "tuner"
aquafire-studio-cli ctl run '{"cmd":"set_tab","track":"Guitar","key":"C major","chords":[{"bar":1,"name":"C5"}],"parts":[{"name":"Rhythm","notes":[{"bar":1,"string":5,"fret":3,"beats":1}]}]}'
```

The rule: every new feature gets a `ctl` command. See [Control](docs/design/BASELINE.md#control).


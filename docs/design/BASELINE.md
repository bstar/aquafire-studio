# STAR/FIRE design baseline

The approved baseline (2026-11-20) combines direction **B's layout** (whole-song vertical lanes) with **C's styling** (Kanagawa colours, Space Grotesk headings, rounded cards, modes, command bar).

The UI must follow this document closely through the early milestones. Change it on purpose, by updating this file first. Don't let the code drift away from it.

- Live canvas: https://claude.ai/artifact/3nzCveEmD3w5umyC7Jj32a#artboard-Baseline (private)
- Mockup source: [`baseline.dc.html`](baseline.dc.html) (needs the canvas runtime to render; the numbers are in its script)

## Screens designed so far

| Screen | Mockup | Canvas board |
|---|---|---|
| Record (baseline) | `baseline.dc.html` | [Baseline](https://claude.ai/artifact/3nzCveEmD3w5umyC7Jj32a#artboard-Baseline) |
| Arrange · import and sync | `import-sync.dc.html` | [Import](https://claude.ai/artifact/3nzCveEmD3w5umyC7Jj32a#artboard-Import) |
| Practice · section loop | `practice.dc.html` | [Practice](https://claude.ai/artifact/3nzCveEmD3w5umyC7Jj32a#artboard-Practice) |
| Arrange · zoomed into a section | `zoom-solo.dc.html` | [Zoom](https://claude.ai/artifact/3nzCveEmD3w5umyC7Jj32a#artboard-Zoom) |
| Tone · the guitar rig | `tone.dc.html` | [Tone](https://claude.ai/artifact/3nzCveEmD3w5umyC7Jj32a#artboard-Tone) |
| Record · takes and + Track | `record.dc.html` | [Record](https://claude.ai/artifact/3nzCveEmD3w5umyC7Jj32a#artboard-Record) |

**What each mode does:**

- **Arrange · import and sync**: Import card, then Sync to the click (verdict, four stats, drift chart, a choice of fixed tempo / tempo map / warp, ±1 ms nudge for bar 1).
- **Practice**: Loop card (badge, counter, loop-length segmented control, previous and next section), then Speed (pitch kept, speed trainer with step chips), then What you hear (segmented control for the reference stem: Off / Dim / Full / Solo). Practice never records.
- **Arrange · zoomed**:
  - **Zoom:** clicking a section zooms the song area to it. The whole song shrinks to a mini-map strip at x 14 (34 px wide) with a frame marking the zoomed window.
  - **Ruler and grid:** bar numbers every bar (mono 13 bold), beat lines at 6% and bar lines at 16%.
  - **Columns:** the reference stems at 96 px, one 88 px column per take, then the Comp column at 136 px.
  - **Comp:** the parts of each take that are used are outlined in that take's colour. Comp segments are coloured by the take they come from, and crossfades are drawn as an X with their length.
  - **Selection:** the selected clip has a 3 px accent outline with trim handles.
  - **Inspector cards:** Selected clip (editable fields), Tools (Select / Split / Trim / Fade / Draw, each with a hotkey), Snap, Takes.

- **Tone** (mode tab between Practice and Record; the song area becomes the Tone workbench):
  - **Tone card:** the tone's name as a menu of saved tones, favourite star, New / Duplicate / Rename (an inline name field; Enter saves, Esc cancels). Gear that didn't load is listed in `rec`.
  - **Signal chain card, stacked rows** (row 68 tall, 18 apart, labels 96 wide, blocks start at x 136, 20 px gaps): FRONT (Gate 196, Comp 214, Boost 196, Phaser 226, Pedal 230) · AMP (capture 430, EQ 270) · CAB (cab 430) · EFFECTS (Echo 250, Room 250). A spine on the left carries the signal down with arrows between rows; an IN cap on the spine at row 0 and an OUT cap after the last effect (click either for input/output level). Each block: 5 px colour bar, hotkey number 1–9 then 0, Space Grotesk 17 name, 32 × 18 switch, mono 12 one-line summary. Selected = `raised` fill + 2 px accent outline; off = dashed; empty = no switch. Colours: gate cyan, compressor blue, boost ok, phaser purple (mag/blue half mix), pedal mag, amp accent, EQ blue, cab orange, echo cyan, room mag. Blocks shrink proportionally when the song area is narrower than the chain.
  - **Block editor card** (border in the block's colour): caps title, Bypass (B). Amp/Pedal: capture name (Space Grotesk 28), gear line, fact chips (architecture, rate, loudness, input calibration, level applied), LEVEL segments Raw / Normalized / Calibrated with a one-line explanation, "Into the amp" / "Out of the amp" knobs, Remove. Cab: IR A and IR B rows (Change / Remove), Blend knob when both are loaded, a warning when the amp capture already includes a cab. Echo: note-value segments (1/4, 1/8 dotted, 1/8, 1/4 dotted, 1/8 triplet, 1/16) plus Repeats / Mix / Darker. Compressor: Sustain (threshold) / Ratio / Attack / Release / Level / Blend knobs and a SQUASH bar (gain reduction, 0 to −24 dB, falls back slowly). Phaser: Rate / Depth / Feedback / Mix. Gate, Boost, EQ, Room: knobs only.
  - **Library card:** Amps / Pedals / Cabs / TONE3000 tabs, search (name, gear, who captured it, file), Open folder, Rescan. Amps/Pedals: filter chips High gain / Crunch / Clean / Amp only / Includes cab; rows show name and file, gear, type, architecture, loudness and a Load button (double-click a row also loads; the loaded one reads "Loaded" in accent). Cabs: "Load into Cab A / Cab B". Empty folders show a well explaining where the files go.
  - **TONE3000 tab:** a "Sign in to TONE3000" button opens the browser (device code shown in mono accent) until signed in. Then: kind chips Amps / Amp only / Full rig / Pedals / Cab IRs, sort chips Most downloaded / Trending / Newest, a search field (Enter) and page ‹ Prev / Next ›. 50 px rows: title (bright; ok-green once downloaded) over "by creator · gear · licence" (orange with "not for a sold release" when the licence is non-commercial); downloads ↓ and favourites ♥ in mono; the A2 or IR count; "have N"; a Download button (98 px; shows "n / m…" with a progress line while fetching, "Get all N" when only part of a pack is here, "Downloaded" when all is), and ↗ to the tone's page. Download takes 12 captures spread across a big pack; files go to `amps/<title>/` or `cabs/<title>/` with `tone3000.json` keeping creator and licence, then the library rescans. Nothing is loaded into the chain by downloading.
  - **Stars:** every readable Amps / Pedals / Cabs row has a star button left of Load (28 px hit area, 9 px star). It is outlined in dim on row hover and hidden otherwise; once starred it is filled in accent and always shown. Starred rows are listed first. A "★ Starred" chip leads the filter chips (next to Load into Cab A / B on Cabs) and shows only starred files. Hotkey **S** stars or unstars what the selected block has loaded (Amp, Pedal, or the Cab slot picked under Load into). Stars are album-wide, in `<album>/starred.json`; the status bar confirms each one.
  - **Inspector · Input card:** the guitar's capture port, Monitoring on/off (M), IN and OUT meters (−60…0 dBFS, mark at −12), a level advice line (no signal / quiet / good / too hot), Monitor level and Interface level knobs (interface level is optional and only needed for Calibrated), gate open/closed.
  - **Hotkeys:** 1–9 and 0 select a block (in chain order), B switches the selected block, M monitoring (in Tone mode M doesn't mute clips).
  - Tone settings save at once and are not undo steps.

- **Mix · Bounce** (built 2026-11-21; no mockup yet): the Bounce card leads Mix mode's inspector.
  - **SAVE TO:** the folder in mono (`~/…` under home; orange "No folder chosen yet" until one is picked), "Choose folder…" / "Change folder…" (the desktop's folder chooser, zenity) and Open. Bounce with no folder asks for one first, then bounces. The folder and every other setting are remembered per album in `<album>/bounce.json`, shared with the assistant.
  - **WHAT:** Whole song / Loop · bars a–b segments, and the chip "Each track as its own file" (stems: every audible track into a "<file> stems" folder as "01 Drums.flac", all normalised by one common gain so their balance holds).
  - **FORMAT:** WAV / FLAC / MP3, then that format's quality: WAV 16-bit / 24-bit / 32-bit float, FLAC 16 / 24-bit, MP3 320 kbps / V0. Switching format keeps the bit depth where it can.
  - **SAMPLE RATE:** the song's rate "(song)" or 44.1 kHz (48 kHz when the song is 44.1). **LEVEL:** As mixed / Peak −1 dB / Peak −0.3 dB. A "Dither to 16-bit" chip for 16-bit formats (on by default; TPDF).
  - **Go:** an accent Bounce button with "the mix · FLAC 24-bit" beside it, a 4 px progress bar and a BOUNCING n% badge while it runs (on a low-priority worker), then a one-line result (ok-green, orange when samples clipped) with "Show it".
  - Files are named "<Song>[ (bars a-b)] YYYY-MM-DD.ext" and never overwrite (" 2", " 3"…). The bounce is the master mix through the safety limiter, without click, count-in, practice part or the listening volume.

- **Track card** (built 2026-11-21; no mockup yet): click a track's name in the lane headers to pick it (the column gets `raised` and a 1.5 px accent outline; click again, ✕ or Esc to let go). Its card leads the inspector in every mode, above the clip card:
  - **Title:** 14 px colour square, name (Space Grotesk 18), STEM / RECORDED badge, MUTED / SOLO / ARMED badges, ✕.
  - **Facts (mono 12):** role · level · pan; length · kHz · mono/stereo · file peak dBFS; clips (muted) · time playing · takes; the file path (mono 11, `dim`) with Show.
  - **Chips:** Mute, Solo, Arm, and "Level 0 dB" / "Centre" when level or pan is off unity.
  - **NAME:** a field with Rename (Enter applies).
  - **GROUP:** "In <group>" with Open group and Take out; for an ungrouped track, a "+ <group>" chip per group and "New group", over "Or drag its name onto another track or a group." (`dim`).
  - **BOUNCE:** "Bounce this track" with its level and pan, no master or limiter, using the Bounce card's folder and format (it asks for a folder if none is set), named "<Song> - <Track> date".
  - **MERGE WITH:** a chip per other track; once any is picked, "Into [name]" and an accent "Merge n" button, plus "Keep the originals (muted)". Merging renders the tracks (clips, level, pan; mute and solo ignored) to a 32-bit float `audio/<name> (merged).wav` and puts one new stem track where the first one was; the originals are removed (or muted). One undo step.
  - **Delete track:** an outlined `rec` button; the first click turns it solid "Click again to delete <name>" for 4 s. Undoable; the audio stays on disk.
  - The assistant is told which track is picked and can do the same: `bounce`, `rename_track`, `delete_track`, `merge_tracks`.

- **Groups** (built 2026-11-21; no mockup yet): a group is a folder of tracks that sit side by side, with its own mute, solo, level and pan acting on all of them on top of each track's own (level adds in dB; pan is a balance after the tracks' pans; a muted group silences its tracks; a soloed group plays all its tracks). A track is in one group at most.
  - **Making one:** drag a track's name (the header's top 58 px) onto another track: both go into a new group named after their shared role ("Guitars", "Vocals"; otherwise "Group 1"). Drag onto a group's tracks, its strip or its folded column to join it (it goes after the group's last track); drag onto the section map or bar ruler to take it out of its group. While dragging, a tag at the pointer (accent; `dim` when there is no target) says what letting go will do ("Gtr L → Guitars", "Gtr L + Drums → new group", "Gtr L → out of Guitars"), and the target gets a 2 px accent outline. The Track card's GROUP row and the assistant do the same.
  - **In the lanes:** with any group, the header grows by a 30 px **group strip** above the track headers. Each group draws a container from the strip to the header's bottom: radius 10, its first track's colour at 6% with a 1 px outline at 55% (1.5 px accent when its card is open), and the same colour at 30% as 1 px lines down the lanes at its edges. In the strip: a ▾/▸ fold chevron, the name in caps (Inter semibold 11; `dim` when muted) with its track count (mono 10, `dim`), then at the right M/S squares, a group level fader and, when the strip is 330 px or wider, a group pan fader (both like the track faders, at the strip's height). Narrower than 190 px, only the name shows; the controls are on the Group card.
  - **Folded:** the group's tracks share one column. Its header shows a small colour bar per track, the track names (Inter 11, wrapped), the group's M/S and its level and pan faders where a track has its own. The lane shows all its tracks' clips overlaid; it is for listening, so clicks there don't select or edit.
  - **Group card:** click a group's name in the strip. It leads the inspector like the Track card (they replace each other; ✕ or Esc closes): title with an outlined colour square, GROUP / MUTED / SOLO / FOLDED badges; "n tracks · level · pan" (mono 12); chips Mute, Solo, Folded, "Level 0 dB", "Centre"; TRACKS, a row per track (click the name for its Track card; Take out), then "Add" chips for the other tracks; NAME with Rename; MERGE "Into [name]" with "Merge tracks" (bounces its tracks into one track in the group); and a two-click Ungroup (removes the group; its tracks keep their own settings).
  - The assistant sees the groups in the song state and uses `group_tracks`, `ungroup_tracks`, `set_group` and `delete_group`. A group fader drag is one undo step, like a track's.

- **Record** (replaces the baseline's Record cards for now; see the change log):
  - **Lanes:** an R square (`rec` when armed) beside M/S on every track header. The armed column uses `raised` in the header and the lane, and shows "● armed" in `rec` instead of its dB. After the last track there is a **+ Track column**: a dashed accent button 92 tall.
  - **Takes in the lanes:** when one run left more than one take (loop passes), each take is a strip at the right of the column, 23 wide and 26 apart (narrower when crowded), with a numbered 22 × 18 tag. Take colours by number: blue, cyan, rec, orange, mag, ok. The playing take is at 85%, the others at 28%. Clicking a strip plays that take there. The take being recorded is a dashed `rec` outline growing from where it began down to the playhead.
  - **+ Track popover** (380 wide, accent border, top right of the song area under the header): Guitar / Bass / Vocal, the name (suggested: Rhythm L, Rhythm R, Lead, Bass, Vocal), rows for Input, Tone and Saves ("your tone + the clean DI"), then Cancel and **Add and arm**.
  - **Now card:** a badge (COUNT-IN n, RECORDING, LISTENING or ARMED), the section and its bars, "track · take N", a mono 88 bar.beat counter (`rec` while recording), the time, count-in dots and an IN meter. Stop and Record buttons (112 × 44), a count-in pill (1 bar / off) and a loop pill (the loop, or "Loop ‹section›"), and a help line naming the measured round trip.
  - **Takes card:** the armed track's takes in number order: radio (plays), colour tag, "Take N", bars · length · plays, Listen (plays it once, alone) and Delete.
  - **Tone card (compact):** the tone's name in accent, Monitoring on/off (M), Edit in Tone, and a chip for each block that is on.
  - **Title bar:** a Record button (56 × 40) after Play: a `rec` dot when a track is armed, solid `rec` blinking while recording.
  - **Status bar:** "● Rhythm L take 3 → audio/Rhythm L/take-3.wav + DI" while recording, and "Disk: N h of recording left" in Record mode.
  - **Hotkeys (Record mode):** R records or stops, Space stops, 1–9 play the armed track's takes as listed, M monitoring.

## Changes made while building

- **2026-11-21 (M3): track groups.** Tracks can go in groups: drag a track's name onto another track or a group. Groups get a strip above the track headers with fold, mute, solo, level and pan, a Group card in the inspector, and assistant commands. A folded group shows as one column. The header is 30 px taller when the song has groups.

- **2026-11-21 (M3): the assistant's border drags freely.** It no longer jumps from card edge to card edge (a tall card locked it); it clicks onto an edge only within 18 px. The assistant can shrink to 160 px, and the cards and conversation always show a scrollbar.
- **2026-11-21 (M3): Bounce, the Track card and merging.** Mix mode gets the Bounce card (WAV/FLAC/MP3, quality, rate, level, stems; folder asked once and remembered per album). Clicking a track name opens its Track card (facts, quick chips, rename, bounce alone, merge with other tracks, delete). The assistant can bounce and merge through the same commands. The header's name area is now the track picker.
- **2026-11-21 (M3): click-to-type levels and pan.** Click a track's dB readout to type a level; a new L/R pan fader sits under it (`set_pan` for the assistant). Double-click for 0 dB is gone: type 0.
- **2026-11-21 (M3): track volume faders.** The dB readout in each track header is now a fader (see Layout › lanes). Before this, a track's level could only be changed by the assistant.
- **2026-11-21 (M3): stars in the Tone library.** Star captures and IRs (button on each row, hotkey S, ★ Starred filter, starred first). This builds the favourites half of the library's "favourites/recent"; recent is not built yet.
- **2026-11-21 (M3): TONE3000 tab in the Tone library.** Browse and download by popularity (TONE3000 asks that only packs the user picks get downloaded: no bulk mirroring). Sign-in is the OAuth device flow; the token lives in `~/.config/starfire/tone3000-token.json`.

- **2026-11-21 (M3): recording, takes, + Track.** Each take saves two 32-bit WAVs in the song's `audio/<track>/`: what you hear (`take-N.wav`) and the clean DI (`take-N-di.wav`). Takes are lined up by the measured round trip. With a loop on, every pass is a take, and the newest full pass plays (a short last pass doesn't). The count-in applies in Record as in Practice. Not built yet: comping across takes, re-amping a DI through another tone, the baseline's What you hear card, and STAR/FIRE noticed in Record. Deleted takes leave their files on disk.

- **2026-11-21 (M3): compressor and phaser pedals.** Both added to the FRONT row as pedals before the amp, in the order Gate · Comp · Boost · Phaser · Pedal (approved option "both as pedals"). FRONT blocks narrowed to fit five; hotkeys extended to 1–9, 0. Both are off in new and existing tones.
- **2026-11-21 (M3): the Tone mode, step 1.** Built as designed above. Not built yet: A/B compare (level-matched, blind), snapshots (Rhythm / Lead / Clean), the gain sweep, the tuner card, Audition and favourites/recent in the library, tone Undo, and the Record-mode compact Tone card.

- **2026-11-21 (M2): the Practice card.** The design's three Practice cards are built as one card, top to bottom:
  - **Badge:** "COUNT-IN n" (accent) while counting in, with n the beats left; otherwise "HEARING THE PART" (orange) during A/B.
  - **Loop:** the current loop's span, plus "Loop ‹section›" for the section under the playhead and "Clear (L)".
  - **Count-in:** Off / 1 bar / 2 bars, then First pass / Every pass.
  - **Your part:** chips for None and each track, each with its track-colour mark. Once a part is picked: its level while practising (Mute / −18 / −12 / −6 dB) and the A/B pill (hotkey A).
  - **Speed:** 50–100% in 10% steps with pitch kept, and a line giving the resulting BPM. `[` and `]` change it by 5%.

  The design's speed trainer and Solo choice are not built yet. The settings are saved with the song and are not undo steps. They take effect only while the Practice tab is showing.
- **2026-11-21 (M1):** a transport cluster was added to the title bar. Arrange mode has no Now card, so without it there was no way to play. Hotkeys: Space plays and stops, Home goes to the beginning, ← and → jump to the previous and next section, Ctrl+Z undoes, L clears the loop.

## Name

The name is written **STAR/FIRE**: upper case with a slash, set with `letter-spacing: 0.32em` so it reads "S T A R / F I R E". It's used in the title bar, the assistant's name ("STAR/FIRE noticed") and the command bar placeholder ("Tell STAR/FIRE what you want…").

## Screen

- The target is the **LG SDQHD (Hyprland output `HDMI-A-1`), 2560 × 2880 physical pixels**. This was corrected on 2026-11-21: the earlier boards assumed a vertical 4K screen, but that isn't the monitor.
- The design is drawn at **1707 × 1920 logical px**, which is 150% scale. Every px value below is logical.
- Hyprland reports scale 1, so STAR/FIRE applies its own UI scale setting (100–200%, default 150%) through egui's zoom factor.
- Reference mockup: [`baseline-lg.dc.html`](baseline-lg.dc.html) ([canvas board](https://claude.ai/artifact/3nzCveEmD3w5umyC7Jj32a#artboard-BaselineLG)).
- The other boards are still drawn at the old 1440 × 2560 size. Their cards and behaviour carry over unchanged; only the geometry below differs.
- The layout is fixed for this one monitor; it's never designed for a phone.

**Geometry at 1707 × 1920:**

| Area | Size |
|---|---|
| Song area | 1028 wide: section map 260 + 8 track columns of 96 |
| Lanes | 1622 tall, so the whole 149-bar song is about 10.9 px per bar. Section cards shorter than 70 px drop their note line. |
| Inspector | 679 wide, one column, gap 14 |

The extra width lets inspector cards lay out horizontally:

- **Now:** counter, beat dots, meter and a 2 × 2 grid of transport buttons in one row.
- **Tone:** presets and A/B in the header row, then all 6 knobs in a single row at 80 px.
- **What you hear:** a 2-column grid.
- **STAR/FIRE noticed:** its actions sit in the header row.
- **Recent changes:** fills the rest.

When the 1440 × 2560 numbers further down disagree with this section, this section wins.

## Layout (top to bottom)

| Region | Height | Contents |
|---|---|---|
| Title bar | 76 | STAR/FIRE · mode tabs (Arrange / Practice / Tone / Record / Mix) · **transport: to the beginning, previous section, Play/Stop (56 × 40, accent), next section, bar.beat (mono 24), time (mono 14)** · spacer · "Aquafire ›" · song name · BPM + meter · theme pill (menu: System / bundled themes / UI scale). On narrow windows the album label goes first, then BPM. |
| Main | fills the rest | left: song area, 948 wide · right: inspector column, 492 wide |
| Status bar | 36, `panel` bg | audio device · rate · buffer and latency · snap · click · assistant backend |

**Song area (left, 948 px):**
- **Header row (110 px tall):**
  - Song-map title cell, 260 px wide.
  - One 86 px column per track. Each column shows a colour bar, the track name, M/S/R buttons and the volume.
    - **Volume fader** (built 2026-11-21): the dB readout (mono 10, `dim`; `bright` on hover) sits over a 3 px bar the width of the column minus 16. The fill is the track colour at 70% (100% on hover; `dim` when muted) and runs from −48 to +12 dB on a 0.6-power curve, so the top 24 dB get most of the width. A 1 px `dim` tick marks 0 dB, and a 4 px `bright` knob shows on hover. Click it to type a level (the field opens with the value selected; Enter or clicking away applies it, Esc cancels; 0 is unity; −inf is not offered, the floor is −96), drag ← → (Shift for fine), or scroll ±0.5 dB (Shift ±0.1). A drag is one undo step: changes to the same track less than 1.5 s apart merge. Armed and analysed columns show their tag until hovered.
    - **Pan fader** (built 2026-11-21): under the volume fader, same size and interactions. The readout is `◂ C ▸`, `◂ L30 ▸` or `◂ R100 ▸`; the fill runs from the centre tick out to the knob. Type `C`, `L30`, `R15`, or a number from −100 to 100. Mono clips pan at constant power (unity at centre); stereo clips use balance (the far side turns down). The header grows to 132 px to fit it.
  - The selected or armed track's column uses `raised`, square (changed 2026-11-21). Clicking the name area picks the track: its column also gets a 1.5 px accent outline and its Track card opens (see Track card).
- **Body: the whole song from top to bottom, never scrolled at normal zoom.**
  - The **section map** is 260 px wide: section cards at x 8 to x 210, radius 10, 2 px apart. Each card shows its name (Space Grotesk 16 bold), its span (mono 11: "bars 17–32", or "bar 32 beat 4 → bar 45" when a border sits on a beat) and a short note. The looping section gets a 30% fill and a 2 px outline.
  - **Bar ruler (changed 2026-11-21; replaces the bare bar numbers every 8 bars):** x 214–258, headed "BAR". A tick per bar (12 px on each 4-bar phrase, 7 px otherwise), 3 px beat ticks when beats are at least 4 px apart, and the bar number (mono 10, `dim`) at every phrase start (every 8 bars if bars are under 14 px). The lanes get matching lines: 7% on phrases, 3% on other bars.
  - **Snap (added 2026-11-21):** the title cell above the map shows "112 bars · 121 BPM · 4/4" and a "Snap Beat ▾" menu: Bar, Beat (default), 1/8, 1/16, Off. Dragged section borders and splits land on it; Shift while dragging means no snap. While a border is dragged, the snap grid shows as accent lines for 4 bars either side, with a tag reading "bar 16 beat 4". The setting is remembered and shows in the status bar.
  - The **track lanes** are 86 px columns with square clips (changed 2026-11-21) and waveforms mirrored around the lane centre. The song area runs flush to the status bar (no bottom padding).
  - The loop region is an accent tint at 7% with dashed edges. The playhead is a 2 px horizontal `rec` line with a position tag.
  - While loop-recording, the armed track's column **splits into one thin strip per take**, numbered with tags. Bars picked for the comp are drawn bright; unpicked bars use 28% opacity.

**Assistant panel (changed 2026-11-21; replaces the full-width command bar):** the bottom of the inspector column. The cards above it take up to 45% of the column by default, or less if they fit in less. The border with the assistant drags freely (changed 2026-11-21: it used to jump between card edges, which locked it under a tall card) and clicks onto a card's bottom edge within 18 px; the dragged height is kept even when the cards are shorter. Double-click resets. The assistant keeps at least 160 px and the cards at least 160 px. Both the cards and the conversation always show their scrollbar. When the cards scroll, a card cut by the top or bottom of the view gets rounded corners and a border there. It is a card (`panel`, radius 14) with:
- A header: star · ASSISTANT · backend and model · Copy · New chat.
- A scrolling conversation that sticks to the bottom. Your messages are right-aligned `raised` bubbles (radius 12). The assistant's text streams in as it is written. Each tool call is a `bg` well (radius 10) showing what it did ("Ran 2 commands: rename section, loop section"), a ✓/✗ line per command result, and collapsed Details holding the raw JSON sent and received.
- A footer under each reply: time, duration, and "Undo these changes" while that reply's changes are still on top of the undo history.
- The input at the bottom: a 3-row `bg` well with the "Tell STAR/FIRE what you want…" placeholder. Enter sends and Shift+Enter starts a new line. Send changes to Stop while the assistant works. Press `/` or Ctrl+K to focus it.

There is one conversation per song, saved in `~/.local/state/starfire/chats/`, which the assistant resumes. The assistant works through STAR/FIRE's MCP tools (`song_state`, `run_commands`, `resolve_positions`, `undo`; see `crates/control`), so it sees each result and checks its own work.

**Inspector column (right, 492 px):** padding 18, gap 16, stacked cards above the assistant panel. Their content depends on the mode; the Record mode cards are:
1. **Now**:
   - RECORDING badge, section name and bar range, pass number.
   - Mono 96 bar.beat counter, time, 4 count-in dots.
   - Input meter.
   - Stop (56 px), Record (84 × 56 px) and pills.
2. **Tone**:
   - Preset segmented control (Mark IIC+ Lead / Mark IV Lead / Plexi · brown).
   - Signal-chain chips with arrows; the selected device is filled with the accent colour.
   - The selected device's card: Space Grotesk 20 accent title, knobs in a 3-column grid, each knob 84 px.
3. **What you hear**: the headphone mix, one row per stem (colour bar, name, level bar, dB, M). The stem being replaced is dimmed to 45%.
4. **STAR/FIRE noticed**: AI observations with one-click actions.
5. **Recent changes**: an action log that fills the remaining space. Each row shows who made the change (You / AI) and has an Undo button.

## Styling

- **Type:**
  - Headings: Space Grotesk, 600–700.
  - UI text: Inter, 14 px base, 12–13 px secondary.
  - Numbers, times, dB, bars: JetBrains Mono.
- **Radii:** cards 14 · inner cards 12 · inputs and segmented controls 10 · section cards 10 · pills 8 · clips and range selections 0 · M/S/R 5.
- **Cards:** `panel` background, 1 px `line` border, padding 18 × 20, 12 gap between children.
- **Pills:** 34 tall, padding 0 14, 13 px semibold. Primary = `accent` fill with `bg` text. Secondary = `raised` fill with a `line` border.
- **Segmented control:** a `bg` well with 4 px padding. The selected segment is filled with `accent`; the others are `dim` text.
- **Knobs:** a 270° arc from 135° to 405°. The track is a 7 px `line` stroke, the value arc a 7 px `accent` stroke, the centre a `raised` disc, and the pointer is `bright`.
- **No** gradients, glows, skeuomorphic hardware textures or emoji. Icons are 2 px stroke line icons.

## Themes

The theme follows the Omarchy theme live by default. It can be overridden manually from the theme pill.

Every colour in the UI comes from one of 14 tokens:

| Token | Use |
|---|---|
| `bg` | window background, lanes |
| `panel` | bars, cards |
| `raised` | selected column, controls, meters' troughs |
| `line` | borders, knob tracks |
| `text` | body text |
| `bright` | headings, values |
| `dim` | secondary text (must be ≥ 4.5:1 on `bg`) |
| `accent` | selection, primary buttons, loop, your track |
| `rec` | recording, playhead |
| `ok` | meters, healthy state |
| `blue` | Verse sections, bass, take 1 |
| `mag` | Reference guitar, Bridge |
| `cyan` | keys, Break, take 2 |
| `orange` | drums, Solo |

Bundled palettes (all hex values are in the `themes()` function in `baseline.dc.html`): Kanagawa (default in the mockup), Gruvbox (the current system theme), Tokyo Night, Catppuccin Mocha, Nord, Everforest.

When following the Omarchy theme, map its `alacritty.toml` colours onto the tokens:

| Token | Alacritty colour |
|---|---|
| background | `bg` |
| foreground | `text` |
| yellow | `accent` |
| red | `rec` |
| green | `ok` |
| blue | `blue` |
| magenta | `mag` |
| cyan | `cyan` |

Derive `panel`, `raised` and `line` by lightening `bg`. Re-read the theme when `omarchy-theme-set` changes the current theme.

## Track colours

| Colour | Tracks |
|---|---|
| `orange` | drums |
| `blue` | bass |
| `mag` | Reference guitar |
| `accent` | your recorded guitar |
| `cyan` | keys |
| `ok` | synth |
| `bright` | lead vocal |
| `dim` | backing vocals |

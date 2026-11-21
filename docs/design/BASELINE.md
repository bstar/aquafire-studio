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

## Changes made while building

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
| Title bar | 76 | STAR/FIRE · mode tabs (Arrange / Practice / Record / Mix) · **transport: to the beginning, previous section, Play/Stop (56 × 40, accent), next section, bar.beat (mono 24), time (mono 14)** · spacer · "Aquafire ›" · song name · BPM + meter · theme pill (menu: System / bundled themes / UI scale). On narrow windows the album label goes first, then BPM. |
| Main | fills the rest | left: song area, 948 wide · right: inspector column, 492 wide |
| Status bar | 36, `panel` bg | audio device · rate · buffer and latency · snap · click · assistant backend |

**Song area (left, 948 px):**
- **Header row (110 px tall):**
  - Song-map title cell, 260 px wide.
  - One 86 px column per track. Each column shows a colour bar, the track name, M/S/R buttons and the volume.
  - The selected or armed track's column uses `raised`, square (changed 2026-11-21).
- **Body: the whole song from top to bottom, never scrolled at normal zoom.**
  - The **section map** is 260 px wide: section cards at x 8 to x 210, radius 10, 2 px apart. Each card shows its name (Space Grotesk 16 bold), its span (mono 11: "bars 17–32", or "bar 32 beat 4 → bar 45" when a border sits on a beat) and a short note. The looping section gets a 30% fill and a 2 px outline.
  - **Bar ruler (changed 2026-11-21; replaces the bare bar numbers every 8 bars):** x 214–258, headed "BAR". A tick per bar (12 px on each 4-bar phrase, 7 px otherwise), 3 px beat ticks when beats are at least 4 px apart, and the bar number (mono 10, `dim`) at every phrase start (every 8 bars if bars are under 14 px). The lanes get matching lines: 7% on phrases, 3% on other bars.
  - **Snap (added 2026-11-21):** the title cell above the map shows "112 bars · 121 BPM · 4/4" and a "Snap Beat ▾" menu: Bar, Beat (default), 1/8, 1/16, Off. Dragged section borders and splits land on it; Shift while dragging means no snap. While a border is dragged, the snap grid shows as accent lines for 4 bars either side, with a tag reading "bar 16 beat 4". The setting is remembered and shows in the status bar.
  - The **track lanes** are 86 px columns with square clips (changed 2026-11-21) and waveforms mirrored around the lane centre. The song area runs flush to the status bar (no bottom padding).
  - The loop region is an accent tint at 7% with dashed edges. The playhead is a 2 px horizontal `rec` line with a position tag.
  - While loop-recording, the armed track's column **splits into one thin strip per take**, numbered with tags. Bars picked for the comp are drawn bright; unpicked bars use 28% opacity.

**Assistant panel (changed 2026-11-21; replaces the full-width command bar):** the bottom of the inspector column. The cards above it take up to 45% of the column by default, or less if they fit in less. Their border with the assistant always snaps to a card's bottom edge, so the assistant never covers half a card. The border drags from card edge to card edge (double-click resets). The assistant keeps at least 240 px and the cards at least 160 px. When the cards scroll, a card cut by the top or bottom of the view gets rounded corners and a border there. It is a card (`panel`, radius 14) with:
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

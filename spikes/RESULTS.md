# M0 spike results (2026-11-20)

All spikes run inside `nix develop` on this workstation:
- CPU: AMD Ryzen AI Max+ 395
- Audio: PipeWire 1.6.9, Scarlett 2i2 2nd Gen
- Desktop: Hyprland

Run a spike with `cargo run --release -p <spike> -- …`.

| # | Spike | Result |
|---|---|---|
| 1 | Nix toolchain | **Pass.** rustc 1.99.1, lilv, suil, JACK (PipeWire's libjack), uv. 56 LV2 / 27 CLAP / 26 VST3 test plugin bundles from Nixpkgs. |
| 2 | Plugin hosting via SoundCraft crates (`spike-plugin-host`) | **Pass.** See below. |
| 3 | JACK duplex on the Scarlett (`spike-jack-duplex`) | **Pass, with the card in the Pro Audio profile:** a fixed 3.44 ms round trip at 64 frames. See below. |
| 4 | NAM inference (`spike-nam-bench`) | **Pass: use `nam-rs`** (pure Rust, no C++ build). See below. |
| 5 | egui/wgpu whole-song lanes (`spike-timeline`) | **Pass.** See below. |

## 2 · Plugin hosting

SoundCraft's crates, pinned to rev `85623f2`, cover both CLAP and VST3.

- **Scan:** 224 CLAP and 223 VST3 plugins in about 0.16 s each.
- **Audio:** LSP Parametric EQ x8 Stereo, Dragonfly Plate and Ratatouille, as both CLAP and VST3, process 64-frame blocks cleanly.
  - Average time per block is under 0.2% of the 1.33 ms budget.
  - The worst single block took 66 µs.
  - Surge XT also loads, in both formats, and reports 775 / 2854 parameters. It produced no audio because it's an instrument and the spike sends it no notes; that's expected, not a failure.
- **Editors:** all open through XWayland (`DISPLAY=:0`): Dragonfly CLAP and VST3, LSP CLAP and VST3. `:1` is a stale X socket.
- **Things to handle:**
  - LSP logs "GLX_ARB_create_context not supported" and falls back. Its optional PipeWire helper library fails to load against the Nix `libpipewire`. Both are harmless.
  - The app must pass `DISPLAY` through when it's launched without one.

## 3 · JACK duplex

Measured on 2026-11-21 with a loopback cable from the Scarlett headphone output into Input 1 (Line).

| Card profile | Period | Reported in + out | Measured round trip | Spread over about 10 clicks |
|---|---|---|---|---|
| HiFi (the default) | 64 | 2.00 + 2.00 ms | 11.2–15.0 ms (median 13.8) | **3.8 ms** |
| HiFi (the default) | 128 | 4.00 + 4.00 ms | 19.8–27.1 ms (median 26.6) | **7.2 ms** |
| **Pro Audio** | 64 | 1.33 + 1.33 ms | **3.44 ms (165 frames)** | **0** (identical) |
| **Pro Audio** | 128 | 2.67 + 2.67 ms | **6.23 ms (299 frames)** | **0** |

- **Why HiFi drifts:** it splits the Scarlett into separate input and output nodes on different clocks. PipeWire adaptively resamples one to match the other, so the latency varies by several milliseconds. That's unusable for sample-accurate recording.
- **Pro Audio** gives one duplex device with a single clock: the latency is fixed and lower.
- **Decisions:**
  - Aquafire Studio runs the Scarlett in the **`pro-audio`** profile. When it starts, it switches the card with `pactl set-card-profile alsa_card.usb-Focusrite_Scarlett_2i2_USB-00 pro-audio`. On exit it restores the profile the card had before (the user's desktop default is `HiFi`).
  - Recording latency compensation uses the **measured** round trip (165 frames at 64), not the sum of reported values. Audio setup gets a one-time "measure latency" step with a loopback cable, stored per device and period size.
  - Port names under Pro Audio are `…Pro:capture_AUX0/AUX1` and `…Pro:playback_AUX0/AUX1`. AUX0 is Input 1 and headphones/line left.
  - The first period after the client connects is 1024 frames. PipeWire then switches to the requested quantum, which causes at most one xrun at startup.

## 4 · NAM (nam-rs 0.4)

Measured on one core, 48 kHz, 64-frame blocks, using the MIT example models from NeuralAmpModelerCore:

| Model | Average share of the budget | Worst block |
|---|---|---|
| A1 WaveNet standard | 14.5% | 1.2 ms (once, on a thread without real-time priority) |
| A2 (SlimmableContainer) | 10.7% | 0.19 ms |
| LSTM | 0.3% | — |

- One amp per tracked part is comfortable.
- nam-rs leaves out resampling, the DC blocker and loudness normalisation, so the built-in NAM device must add them.

## 5 · Timeline rendering

- **Peak cache:** for each of the 7 stems (4:55, 16-bit), building a 200-peaks-per-second cache takes about 0.36 s.
- **Drawing:** the whole song in lanes, animated playhead and zoom, drawn as one mesh with a quad per pixel row per lane. Over 1434 frames: average 6.95 ms (144 fps, locked to vsync), p99 7.58 ms, maximum 14.2 ms.
- **Monitors:** Hyprland reports scale 1 on both monitors. The target is the LG SDQHD (confirmed 2026-11-21), and the design was redrawn at 1707×1920 logical:
  - DP-4 is 3840×2160 at 144 Hz, landscape.
  - HDMI-A-1 (LG SDQHD, the Aquafire Studio screen) is 2560×2880.
- So Aquafire Studio applies its own UI scale (`zoom_factor`) and doesn't rely on the compositor's scale.

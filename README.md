# Starfire

A personal Linux DAW for recording the Aquafire albums.

## Development environment

Everything comes from the Nix flake, so no system packages are needed:

```sh
nix develop
```

The shell provides:

- **Rust**, with clippy and rust-analyzer.
- **Audio libraries**: lilv, suil, rubberband and ALSA. `libjack.so.0` is PipeWire's JACK
  implementation, so Starfire runs as a JACK client of the system PipeWire.
- **Python sidecars**: `uv` for the analysis tools (beat tracking, drum transcription).
- **Test plugins** from Nixpkgs (LSP, Dragonfly, x42, DrumGizmo, Surge XT, setBfree, Ratatouille,
  NAM LV2, zam). They are exposed through `LV2_PATH`, `CLAP_PATH` and `VST3_PATH`.

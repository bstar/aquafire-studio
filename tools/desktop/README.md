# Desktop integration (copies of the installed files)

| File | Installed at |
|---|---|
| `aquafire-studio` | `~/.local/bin/aquafire-studio`: launch script, runs the release build in `nix develop` as its own systemd user service (the Omarchy launcher's RLIMIT_RTTIME is 0) |
| `aquafire-studio.desktop` | `~/.local/share/applications/` |
| `aquafire-studio.svg` | `~/.local/share/icons/hicolor/scalable/apps/` |
| `60-scarlett-pro-audio.conf` | `~/.config/wireplumber/wireplumber.conf.d/`: turns off PipeWire's capture/playback auto-link on the Scarlett's pro-audio nodes, which caused crackle below 512 frames |

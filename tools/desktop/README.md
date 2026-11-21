# Desktop integration (copies of the installed files)

| File | Installed at |
|---|---|
| `starfire` | `~/.local/bin/starfire`: launch script, runs the release build in `nix develop` as its own systemd user service (the Omarchy launcher's RLIMIT_RTTIME is 0) |
| `starfire.desktop` | `~/.local/share/applications/` |
| `starfire.svg` | `~/.local/share/icons/hicolor/scalable/apps/` |
| `60-scarlett-pro-audio.conf` | `~/.config/wireplumber/wireplumber.conf.d/`: turns off PipeWire's capture/playback auto-link on the Scarlett's pro-audio nodes, which caused crackle below 512 frames |

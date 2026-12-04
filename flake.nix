{
  description = "Aquafire Studio: a personal Linux DAW for recording albums";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      # Aquafire Studio targets this one Linux workstation only.
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };

      # The open-source plugins Aquafire Studio is developed and tested against.
      # They come from Nixpkgs, not the host distro, so they link against the same
      # glibc and libraries as the binary that loads them.
      # Odin 2's factory sounds: the package builds them into the plugin for its own
      # browser only, so take the patch files from its source (GPL-3, same version).
      odinSounds = pkgs.runCommand "odin2-factory-presets" { } ''
        mkdir -p $out/share/odin2/Soundbanks
        cp -r "${pkgs.odin2.src}/assets/Soundbanks/Factory Presets" $out/share/odin2/Soundbanks/
      '';

      plugins = pkgs.symlinkJoin {
        name = "aquafire-studio-plugins";
        paths = with pkgs; [
          lsp-plugins            # EQ, compressor, gate, de-esser, delay, chorus/flanger/phaser (CLAP/LV2/VST3)
          dragonfly-reverb       # plate / hall / room (CLAP/LV2/VST3)
          x42-plugins            # fat1 pitch correction, tuner, fil4, zeroconvolv (LV2)
          x42-avldrums           # multi-out drum kits (LV2), DrumGizmo fallback
          drumgizmo              # sampled rock kits (LV2 only)
          surge-xt               # synth (CLAP/VST3)
          setbfree               # tonewheel organ with rotary speaker (LV2)
          ob-xf                  # analogue polysynth in the OB-X family (CLAP/LV2/VST3)
          sfizz-ui               # SFZ sample player, for sampled pianos (LV2/VST3)
          zam-plugins            # extra dynamics / delay (CLAP/LV2/VST3)
          ratatouille-lv2        # reference NAM + IR host to compare our built-in NAM against
          neural-amp-modeler-lv2 # reference NAM loader
          odin2                  # 24-voice synth with ladder filters (LV2/VST3/CLAP, GPL-3)
          odinSounds
          chow-tape-model        # analogue tape machine, the Tape stage on every track (LV2, GPL-3)
        ];
      };

      # PipeWire client config for Aquafire Studio's JACK connection. The stock jack.conf lets the
      # realtime module ask the desktop portal for the allowed realtime budget; on this host the
      # portal fails ("Could not map tid") and the module sets RLIMIT_RTTIME to 0, after which
      # rtkit grants RT anyway and the kernel SIGKILLs the app the first time its audio thread
      # is caught running. Skip the portal (rtkit answers with its 200 ms budget) and cap the
      # budget explicitly. Verified 2026-11-21: limit 0 → killed within seconds; see commit log.
      pipewireConf = pkgs.runCommand "aquafire-studio-pipewire-conf" { } ''
        mkdir -p $out
        cp -r ${pkgs.pipewire}/share/pipewire/. $out/
        chmod -R u+w $out
        substituteInPlace $out/jack.conf \
          --replace-fail "#rtportal.enabled = true" "rtportal.enabled = false" \
          --replace-fail "#rt.time.soft = -1" "rt.time.soft = 200000" \
          --replace-fail "#rt.time.hard = -1" "rt.time.hard = 200000"
      '';

      # Libraries opened at runtime (dlopen) rather than linked.
      runtimeLibs = with pkgs; [
        pipewire.jack          # libjack.so.0 that talks to the host's PipeWire daemon
        vulkan-loader libGL
        wayland libxkbcommon
        libX11 libXcursor libXi libXrandr libxcb   # XWayland plugin editor windows
        fontconfig
      ];
    in {
      devShells.${system}.default = pkgs.mkShell {
        packages = with pkgs; [
          # Rust
          cargo rustc rustfmt clippy rust-analyzer
          # Native build tooling
          pkg-config cmake clang lld
          # Audio libraries
          # libjack2 only supplies headers and jack.pc for the build; at runtime
          # LD_LIBRARY_PATH resolves libjack.so.0 to PipeWire's implementation.
          alsa-lib pipewire pipewire.jack libjack2 lilv suil lv2 serd sord sratom rubberband
          # GUI
          vulkan-headers
          # Bounce encoders (FLAC and MP3)
          flac lame
          # Analysis sidecars (beat tracking, drum transcription)
          uv python3
          # Handy audio tools
          ffmpeg carla
        ] ++ runtimeLibs;

        LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath runtimeLibs;
        PIPEWIRE_CONFIG_DIR = "${pipewireConf}";

        # GPU drivers. The Nix-built Vulkan and GL loaders above do not search the host's
        # /usr/share/vulkan or /usr/share/glvnd, so without these the window cannot get a
        # GPU surface at all ("Failed to create surface for any enabled backend"). Use
        # Nixpkgs' Mesa: built against the same libraries as the loaders. radeon = RADV for
        # the Radeon 8060S; lvp (lavapipe, CPU) is the fallback if RADV cannot start.
        VK_DRIVER_FILES = "${pkgs.mesa}/share/vulkan/icd.d/radeon_icd.x86_64.json:${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.x86_64.json";
        __EGL_VENDOR_LIBRARY_FILENAMES = "${pkgs.mesa}/share/glvnd/egl_vendor.d/50_mesa.json";
        LIBGL_DRIVERS_PATH = "${pkgs.mesa}/lib/dri";
        GBM_BACKENDS_PATH = "${pkgs.mesa}/lib/gbm";

        LV2_PATH = "${plugins}/lib/lv2";
        CLAP_PATH = "${plugins}/lib/clap";
        VST3_PATH = "${plugins}/lib/vst3";
        LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";
        RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
        RUST_BACKTRACE = "1";
      };
    };
}

//! Aquafire Studio: a personal Linux DAW for recording albums one part at a time.

use std::path::PathBuf;

fn state_dir() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".local/state")).join("aquafire-studio")
}

/// Writes log lines to stderr and to ~/.local/state/aquafire-studio/aquafire-studio.log.
struct Tee(Option<std::fs::File>);

impl std::io::Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        if let Some(f) = &mut self.0 {
            let _ = f.write_all(buf);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(f) = &mut self.0 {
            let _ = f.flush();
        }
        std::io::stderr().flush()
    }
}

fn main() {
    // `aquafire-studio mcp --socket PATH`: the assistant's tool server (started by the assistant's CLI).
    // It must not touch the app's log or the audio interface.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("mcp") {
        let sock = args.iter().position(|a| a == "--socket").and_then(|i| args.get(i + 1)).map(PathBuf::from).unwrap_or_else(aquafire_studio_control::default_socket);
        if let Err(e) = aquafire_studio_control::mcp_stdio(&sock) {
            eprintln!("aquafire-studio mcp: {e}");
            std::process::exit(1);
        }
        return;
    }
    // Renamed from an older name: take over its settings, state and song files, once.
    if aquafire_studio_model::folders::old_app_running() {
        eprintln!("The app is still running under its old name. Close it first, then start Aquafire Studio.");
        std::process::exit(1);
    }
    let taken_over = aquafire_studio_model::folders::take_over_old_name();
    // Plugin windows (DrumGizmo's) are X11, through XWayland. When the launcher's environment
    // has no DISPLAY, use the first X server. Done first, before any other thread starts.
    if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty())
        && let Some(d) = first_x_display()
    {
        // SAFETY: no other thread runs yet.
        unsafe { std::env::set_var("DISPLAY", d) };
    }
    let dir = state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let log_path = dir.join("aquafire-studio.log");
    // Keep the previous run's log next to this one.
    let _ = std::fs::rename(&log_path, dir.join("aquafire-studio.previous.log"));
    let file = std::fs::File::create(&log_path).ok();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info,wgpu=warn,naga=warn,eframe=warn,egui_wgpu=warn,zbus=warn,tracing=warn"))
        .target(env_logger::Target::Pipe(Box::new(Tee(file))))
        .init();
    log::info!("Aquafire Studio {} starting", env!("CARGO_PKG_VERSION"));
    for line in &taken_over {
        log::info!("taken over from the old name: {line}");
    }
    // A panic anywhere: record where, put the audio interface back, then let it unwind/exit.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        log::error!("PANIC in thread {:?}: {info}\n{bt}", std::thread::current().name());
        aquafire_studio_audio::restore_saved_profile(aquafire_studio_audio::SCARLETT_CARD);
        default_hook(info);
    }));
    fix_runtime_dir();
    warn_if_realtime_limit_is_zero();
    // Ctrl-C or a kill skips Drop, so put the audio interface's profile back here too.
    let _ = ctrlc::set_handler(|| {
        log::warn!("Aquafire Studio received an interrupt or termination signal; restoring the audio profile and quitting");
        aquafire_studio_audio::restore_saved_profile(aquafire_studio_audio::SCARLETT_CARD);
        std::process::exit(130);
    });
    let result = aquafire_studio_ui::run();
    match &result {
        Ok(()) => log::info!("Aquafire Studio closed normally"),
        Err(e) => log::error!("Aquafire Studio could not open its window: {e}"),
    }
    // Belt and braces: the profile guard restores on drop, this covers any path that skipped it.
    aquafire_studio_audio::restore_saved_profile(aquafire_studio_audio::SCARLETT_CARD);
    if result.is_err() {
        std::process::exit(1);
    }
}

/// RLIMIT_RTTIME is inherited, and a process can't raise it back. Omarchy's app launcher runs in
/// quickshell, whose limit PipeWire sets to 0, so anything started straight from it inherits 0
/// and the kernel would kill Aquafire Studio's audio thread. ~/.local/bin/aquafire-studio avoids that by
/// starting Aquafire Studio as its own systemd user service. Say so plainly if it happens anyway.
fn warn_if_realtime_limit_is_zero() {
    if aquafire_studio_audio::rt_time_limit_us() == Some(0) {
        log::error!(
            "Aquafire Studio was started by a process whose realtime limit (RLIMIT_RTTIME) is 0, and it \
             can't be raised from here, so audio will stay off. Launch it with ~/.local/bin/aquafire-studio \
             (the app launcher entry does) or from a terminal."
        );
    }
}

/// Wayland and PipeWire find their sockets through `XDG_RUNTIME_DIR`. Some shells (a stale
/// nix-shell inherited by tmux, for one) point it at a temporary folder that has neither; then
/// the window cannot be created and audio cannot connect. When the Wayland socket is not where
/// the variable says, fall back to the login session's `/run/user/<uid>`.
fn fix_runtime_dir() {
    let display = std::env::var("WAYLAND_DISPLAY").unwrap_or_else(|_| "wayland-1".into());
    let current = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let has_socket = |dir: &PathBuf| dir.join(&display).exists() || PathBuf::from(&display).is_absolute();
    if current.as_ref().is_some_and(has_socket) {
        return;
    }
    let Some(uid) = std::fs::read_to_string("/proc/self/status").ok().and_then(|s| s.lines().find_map(|l| l.strip_prefix("Uid:").and_then(|v| v.split_whitespace().next().map(str::to_string)))) else {
        return;
    };
    let session = PathBuf::from(format!("/run/user/{uid}"));
    if has_socket(&session) {
        log::warn!("XDG_RUNTIME_DIR was {:?}, which has no Wayland socket; using {}", current, session.display());
        // SAFETY: single-threaded here; nothing else has started reading the environment.
        unsafe {
            std::env::set_var("XDG_RUNTIME_DIR", &session);
            if std::env::var_os("WAYLAND_DISPLAY").is_none() {
                std::env::set_var("WAYLAND_DISPLAY", &display);
            }
        }
    }
}

/// `:N` for the lowest-numbered X server socket in `/tmp/.X11-unix`.
fn first_x_display() -> Option<String> {
    std::fs::read_dir("/tmp/.X11-unix").ok()?.flatten().filter_map(|e| e.file_name().to_str()?.strip_prefix('X')?.parse::<u32>().ok()).min().map(|n| format!(":{n}"))
}

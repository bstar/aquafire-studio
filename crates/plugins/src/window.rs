//! A plugin's own window (its LV2 UI), for DrumGizmo: an X11 UI that opens a window of its
//! own (through XWayland here) and talks to the running instance directly
//! (`instance-access`), so nothing passes through the host.
//!
//! The UI lives on a thread of its own, which creates it, keeps it going (`idle`, about 30
//! times a second) and destroys it. Dropping the [`PluginWindow`] closes it and waits for that
//! thread, so it must be dropped before the instance it points at (see
//! `aquafire_studio_engine::instrument::Player`).

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// What a plugin window needs from a running instance.
#[derive(Debug, Clone)]
pub struct UiTarget {
    /// The instance's `LV2_Handle`, as an address. Valid while the instance lives.
    pub handle: usize,
    pub plugin_uri: String,
    pub ui_uri: String,
    /// The UI's shared library (DrumGizmo's is the plugin's own).
    pub binary: PathBuf,
    pub bundle: PathBuf,
}

#[repr(C)]
struct Feature {
    uri: *const c_char,
    data: *mut c_void,
}

type WriteFn = extern "C" fn(*mut c_void, u32, u32, u32, *const c_void);

#[repr(C)]
struct UiDescriptor {
    uri: *const c_char,
    instantiate: Option<unsafe extern "C" fn(*const UiDescriptor, *const c_char, *const c_char, WriteFn, *mut c_void, *mut *mut c_void, *const *const Feature) -> *mut c_void>,
    cleanup: Option<unsafe extern "C" fn(*mut c_void)>,
    port_event: Option<unsafe extern "C" fn(*mut c_void, u32, u32, u32, *const c_void)>,
    extension_data: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
}

#[repr(C)]
struct Resize {
    handle: *mut c_void,
    ui_resize: extern "C" fn(*mut c_void, c_int, c_int) -> c_int,
}

#[repr(C)]
struct Idle {
    idle: Option<unsafe extern "C" fn(*mut c_void) -> c_int>,
}

extern "C" fn no_write(_: *mut c_void, _: u32, _: u32, _: u32, _: *const c_void) {}
// The window sizes itself; nothing on our side to fit.
extern "C" fn no_resize(_: *mut c_void, _: c_int, _: c_int) -> c_int {
    0
}

/// An open plugin window. Dropping it closes the window.
pub struct PluginWindow {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    alive: Arc<AtomicBool>,
}

impl PluginWindow {
    /// Opens the window for `target`. Returns once the UI is made (or failed to be).
    pub fn open(target: UiTarget) -> Result<PluginWindow, String> {
        if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
            return Err("plugin windows need XWayland (DISPLAY is not set)".into());
        }
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let (s, a) = (stop.clone(), alive.clone());
        let thread = std::thread::Builder::new()
            .name("plugin-window".into())
            .spawn(move || {
                // SAFETY: the target's handle stays valid until this thread ends (the owner joins
                // it before dropping the instance), and the UI is made, idled and destroyed only
                // here, as LV2 requires.
                if let Err(e) = unsafe { run_ui(&target, &s, &a, &tx) } {
                    let _ = tx.send(Err(e));
                }
            })
            .map_err(|e| e.to_string())?;
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => Ok(PluginWindow { stop, thread: Some(thread), alive }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                Err("the plugin window did not open".into())
            }
        }
    }

    /// Still open.
    pub fn is_open(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }
}

impl Drop for PluginWindow {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn cstr(s: &str) -> Result<CString, String> {
    CString::new(s).map_err(|e| e.to_string())
}

unsafe fn run_ui(t: &UiTarget, stop: &AtomicBool, alive: &AtomicBool, ready: &std::sync::mpsc::Sender<Result<(), String>>) -> Result<(), String> {
    // The library is the one the plugin was loaded from, so this finds the same copy in memory.
    let lib = unsafe { libloading::Library::new(&t.binary) }.map_err(|e| format!("{}: {e}", t.binary.display()))?;
    let get: libloading::Symbol<unsafe extern "C" fn(u32) -> *const UiDescriptor> = unsafe { lib.get(b"lv2ui_descriptor\0") }.map_err(|e| format!("no LV2 UI in {}: {e}", t.binary.display()))?;
    let desc = (0..16).map(|i| unsafe { get(i) }).take_while(|d| !d.is_null()).find(|d| unsafe { CStr::from_ptr((**d).uri) }.to_str() == Ok(t.ui_uri.as_str())).ok_or_else(|| format!("{} has no UI {}", t.binary.display(), t.ui_uri))?;
    let d = unsafe { &*desc };
    let instantiate = d.instantiate.ok_or("the UI cannot be made")?;
    let idle = d.extension_data.map(|f| unsafe { f(c"http://lv2plug.in/ns/extensions/ui#idleInterface".as_ptr()) } as *const Idle).filter(|p| !p.is_null()).and_then(|p| unsafe { (*p).idle });

    let mut resize = Resize { handle: std::ptr::null_mut(), ui_resize: no_resize };
    let features = [
        Feature { uri: c"http://lv2plug.in/ns/ext/instance-access".as_ptr(), data: t.handle as *mut c_void },
        Feature { uri: c"http://lv2plug.in/ns/extensions/ui#resize".as_ptr(), data: (&raw mut resize).cast() },
        Feature { uri: c"http://lv2plug.in/ns/extensions/ui#idleInterface".as_ptr(), data: std::ptr::null_mut() },
    ];
    let list: [*const Feature; 4] = [&features[0], &features[1], &features[2], std::ptr::null()];
    let plugin_uri = cstr(&t.plugin_uri)?;
    let mut bundle = t.bundle.to_string_lossy().into_owned();
    if !bundle.ends_with('/') {
        bundle.push('/');
    }
    let bundle = cstr(&bundle)?;
    let mut widget: *mut c_void = std::ptr::null_mut();
    let ui = unsafe { instantiate(desc, plugin_uri.as_ptr(), bundle.as_ptr(), no_write, std::ptr::null_mut(), &mut widget, list.as_ptr()) };
    if ui.is_null() {
        return Err("the plugin would not make its window".into());
    }
    alive.store(true, Ordering::Release);
    let _ = ready.send(Ok(()));
    while !stop.load(Ordering::Acquire) {
        if let Some(f) = idle
            && unsafe { f(ui) } != 0
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(33));
    }
    if let Some(c) = d.cleanup {
        unsafe { c(ui) };
    }
    alive.store(false, Ordering::Release);
    // `lib` closes here; the plugin still holds the library open, so its code stays loaded.
    drop(lib);
    Ok(())
}

/// The file path in a `file://` URI.
pub(crate) fn file_path(uri: &str) -> Option<PathBuf> {
    let p = uri.strip_prefix("file://")?;
    // `file://host/path` or `file:///path`.
    let p = if p.starts_with('/') { p } else { &p[p.find('/')?..] };
    let mut out = Vec::with_capacity(p.len());
    let b = p.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).ok()?, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    Some(Path::new(std::str::from_utf8(&out).ok()?).to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_become_paths() {
        assert_eq!(file_path("file:///nix/store/x/lib/lv2/drumgizmo.lv2/drumgizmo.so"), Some(PathBuf::from("/nix/store/x/lib/lv2/drumgizmo.lv2/drumgizmo.so")));
        assert_eq!(file_path("file://localhost/a%20b/c"), Some(PathBuf::from("/a b/c")));
        assert_eq!(file_path("http://x"), None);
    }
}

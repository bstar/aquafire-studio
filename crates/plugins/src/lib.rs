//! Plugin instruments Aquafire Studio plays from MIDI notes.
//!
//! For now that is DrumGizmo, an open-source sampled drum kit player (LV2), with its kits
//! in `~/Music/Aquafire Studio/kits` (see [`kit`]). An [`Instrument`] is made off the audio thread
//! (loading a kit takes a while) and then only run.

pub mod drumgizmo;
pub mod drummix;
pub mod kit;
pub mod keys;
pub mod synth;
pub mod vitrum;
pub mod tape;
pub mod window;

pub use drumgizmo::DrumGizmo;
pub use kit::{Kit, find_kits, kits_dir, read_kit};
pub use window::{PluginWindow, UiTarget};

use std::path::Path;
use std::time::Duration;

/// A MIDI message at a frame offset in the block being run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub at: u32,
    pub data: [u8; 3],
}

impl Event {
    /// A drum note as the engine keeps it: a hit at `vel` 1–127, or, at `vel` 0, a hand on the
    /// drum that stops it ringing (sent as polyphonic aftertouch, which DrumGizmo chokes on).
    pub fn drum(at: u32, key: u8, vel: u8) -> Event {
        Event { at, data: if vel == 0 { [0xa9, key & 0x7f, 127] } else { [0x99, key & 0x7f, vel.min(127)] } }
    }

    /// A keyboard note as the engine keeps it: down at `vel` 1–127, up at `vel` 0.
    pub fn key(at: u32, key: u8, vel: u8) -> Event {
        Event { at, data: if vel == 0 { [0x80, key & 0x7f, 0] } else { [0x90, key & 0x7f, vel.min(127)] } }
    }

    /// Whether this stops a drum instead of hitting it.
    pub fn is_choke(&self) -> bool {
        self.data[0] & 0xf0 == 0xa0
    }
}

/// Something that turns MIDI into stereo audio.
pub trait Instrument: Send {
    /// Renders `left.len()` frames into `left`/`right` (overwriting them), playing `events`
    /// (in time order, offsets inside the block). Realtime-safe as long as the length stays the
    /// one it was made for (see [`DrumGizmo::load`]).
    fn run(&mut self, events: &[Event], left: &mut [f32], right: &mut [f32]);

    /// The musician's level and EQ per drum, if its mix has them (see [`drummix::Control`]).
    fn mix_control(&self) -> Option<std::sync::Arc<drummix::Control>> {
        None
    }

    /// Moves one of a keyboard's controls ([`keys::knobs`], by index) from the next block on.
    /// Realtime-safe.
    fn tweak(&mut self, _knob: u16, _value: f32) {}

    /// What its own window needs, if it has one (see [`window`]).
    fn ui(&self) -> Option<UiTarget> {
        None
    }
}

/// Loads a DrumGizmo kit file (with the MIDI map found next to it) and waits until it plays,
/// for running `block` frames at a time.
pub fn open_kit(file: &Path, sample_rate: u32, block: usize, offline: bool) -> Result<Box<dyn Instrument>, String> {
    let folder = file.parent().ok_or("a kit file needs its folder")?;
    let kit = kit::kits_in(folder).into_iter().find(|k| k.file == file).map(Ok).unwrap_or_else(|| read_kit(file, None))?;
    Ok(Box::new(DrumGizmo::load(&kit, sample_rate, block, offline, Duration::from_secs(600))?))
}

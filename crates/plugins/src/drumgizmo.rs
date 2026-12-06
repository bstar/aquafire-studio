//! DrumGizmo (`http://drumgizmo.org/lv2`), hosted in-process through livi.
//!
//! DrumGizmo takes MIDI on one atom port and plays the kit's channels on 16 mono outputs.
//! The kit and MIDI map are set through LV2 state: a base64 chunk holding DrumGizmo's config
//! XML. It loads the kit on its own thread and drops notes until it is done, so
//! [`DrumGizmo::load`] plays a quiet probe note until it hears it (off the audio thread),
//! then lets the probe die away. In offline mode (freewheel) DrumGizmo waits for its sample
//! streaming instead of skipping, so a bounce never misses a hit.

use crate::kit::{Kit, channel_pan, escape};
use crate::{Event, Instrument, UiTarget};
use std::time::{Duration, Instant};

pub const URI: &str = "http://drumgizmo.org/lv2";
const OUTPUTS: usize = 16;
/// The largest block DrumGizmo is run with; longer ones are split.
pub const MAX_BLOCK: usize = 8192;
/// Room for the MIDI of one block, bytes (about 600 notes).
const SEQ_BYTES: usize = 16 * 1024;
/// The whole kit's level in the stereo mix.
const KIT_GAIN: f32 = 0.5;
/// The mixed kit's output level, after its saturation: about as loud as a mastered drum stem.
pub const MIX_GAIN: f32 = 0.9;

pub struct DrumGizmo {
    instance: livi::Instance,
    features: std::sync::Arc<livi::Features>,
    seq: livi::event::LV2AtomSequence,
    outs: Vec<Vec<f32>>,
    /// Left/right gain of each output.
    pans: Vec<[f32; 2]>,
    /// The rock mix of the mics; `None` sums them flat (see [`DrumGizmo::set_mix`]).
    mix: Option<crate::drummix::DrumMix>,
    /// The mics as the kit gives them, kept while a measurement asks for them.
    raw: Option<Vec<Vec<f32>>>,
    /// The kit's channels and the rate, to make the mix again.
    channels: Vec<String>,
    sample_rate: f32,
    /// The musician's level and EQ per drum, read by the mix.
    control: std::sync::Arc<crate::drummix::Control>,
    /// The plugin's library and bundle, for its window.
    files: Option<(std::path::PathBuf, std::path::PathBuf)>,
    /// Fast repeats go to the drum's spare copies. Off while the kit loads.
    spread: Option<Spread>,
}

/// DrumGizmo plays a drum softer when it was hit a moment before (a tired arm: a quarter of
/// the strength right after a hit, back to full over about 0.4 s). A hand does that; a foot
/// playing double kick does not, and with a sampled kick the soft hit is a far quieter
/// sample, so fast doubles all but vanish. A kit can therefore give a drum spare copies
/// ([`Kit::spares`]): a hit within [`Spread::WITHIN_S`] of the last one on that drum plays
/// the next copy, which is rested. Slower hits play the drum itself, as they always did.
struct Spread {
    /// (the drum's note, its spares, the frame of its last hit, which copy that played).
    drums: Vec<(u8, Vec<u8>, Option<u64>, usize)>,
    /// Frames run so far.
    clock: u64,
    within: u64,
}

impl Spread {
    /// Shorter than an eighth note at any tempo a song is likely to have, so only sixteenths
    /// and faster are spread.
    const WITHIN_S: f64 = 0.2;

    fn new(kit: &Kit, sample_rate: u32) -> Option<Spread> {
        let drums: Vec<_> = kit.spares.iter().filter(|(_, s)| !s.is_empty()).map(|(n, s)| (*n, s.clone(), None, 0)).collect();
        (!drums.is_empty()).then(|| Spread { drums, clock: 0, within: (Spread::WITHIN_S * sample_rate as f64) as u64 })
    }

    /// The notes of `key`'s copies.
    fn spares(&self, key: u8) -> &[u8] {
        self.drums.iter().find(|d| d.0 == key).map_or(&[], |d| &d.1)
    }

    /// The note to play for a note-on at `at` frames into the block being run.
    fn note(&mut self, data: [u8; 3], at: u32) -> u8 {
        if data[0] & 0xf0 != 0x90 || data[2] == 0 {
            return data[1];
        }
        let now = self.clock + at as u64;
        let Some((note, spares, last, copy)) = self.drums.iter_mut().find(|d| d.0 == data[1]) else { return data[1] };
        *copy = if last.is_some_and(|t| now.saturating_sub(t) < self.within) { (*copy + 1) % (spares.len() + 1) } else { 0 };
        *last = Some(now);
        if *copy == 0 { *note } else { spares[*copy - 1] }
    }
}

fn b64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len() * 4 / 3 + 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            s.push(if k <= c.len() { T[(n >> (18 - 6 * k) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// The LV2 state that points DrumGizmo at a kit.
fn state_ttl(kit: &Kit) -> String {
    let midimap = kit.midimap.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let cfg = format!(
        "<config version=\"1.0\">\n  <value name=\"drumkitfile\">{}</value>\n  <value name=\"midimapfile\">{}</value>\n  <value name=\"enable_resampling\">true</value>\n  <value name=\"disk_cache_enable\">true</value>\n</config>",
        escape(&kit.file.to_string_lossy()),
        escape(&midimap)
    );
    format!(
        "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n@prefix pset: <http://lv2plug.in/ns/ext/presets#> .\n@prefix state: <http://lv2plug.in/ns/ext/state#> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n<urn:aquafire-studio:drumgizmo> a pset:Preset ;\n lv2:appliesTo <{URI}> ;\n state:state [ <http://drumgizmo.org/lv2/atom#config> \"{}\"^^xsd:base64Binary ] .\n",
        b64(cfg.as_bytes())
    )
}

impl DrumGizmo {
    /// Loads `kit` and waits until it plays (up to `timeout`). Slow: run it off the audio
    /// thread. `block` is the length it will be run with: DrumGizmo reallocates (tens of
    /// milliseconds) whenever that changes, so it is warmed up at that size and should then
    /// always be run with it. `offline` is for bounces (DrumGizmo's freewheel mode).
    pub fn load(kit: &Kit, sample_rate: u32, block: usize, offline: bool, timeout: Duration) -> Result<DrumGizmo, String> {
        if kit.midimap.is_none() {
            return Err(format!("{} has no MIDI map next to it", kit.name));
        }
        let world = crate::world();
        let plugin = world.plugin_by_uri(URI).ok_or("DrumGizmo is not installed (it comes with the dev shell's LV2_PATH)")?;
        let features = world.try_build_features(livi::FeaturesBuilder { min_block_length: 1, max_block_length: MAX_BLOCK }).map_err(|e| format!("DrumGizmo: {e:?}"))?;
        // SAFETY: DrumGizmo is a plain LV2 instrument with no required features; the instance
        // is only ever run from one thread at a time (it moves to the audio thread whole).
        let mut instance = unsafe { plugin.instantiate(features.clone(), sample_rate as f64) }.map_err(|e| format!("DrumGizmo: {e:?}"))?;
        let state = world.state_from_string(&features, &state_ttl(kit)).map_err(|e| format!("DrumGizmo state: {e:?}"))?;
        instance.restore_state(&state).map_err(|e| format!("DrumGizmo state: {e:?}"))?;
        instance.set_control_input(livi::PortIndex(0), if offline { 1.0 } else { 0.0 });
        let n = kit.channels.len().clamp(1, OUTPUTS);
        let pans = (0..OUTPUTS)
            .map(|i| {
                if i >= n {
                    return [0.0, 0.0];
                }
                // Constant power: a centred close mic is −3 dB on each side.
                let a = (channel_pan(&kit.channels[i]) + 1.0) * std::f32::consts::FRAC_PI_4;
                [a.cos() * KIT_GAIN, a.sin() * KIT_GAIN]
            })
            .collect();
        let seq = livi::event::LV2AtomSequence::new(&features, SEQ_BYTES);
        let raw = plugin.raw();
        let files = raw.library_uri().and_then(|n| n.as_uri().and_then(crate::window::file_path)).zip(raw.bundle_uri().as_uri().and_then(crate::window::file_path));
        // The kit loads for seconds from here on: others must not wait for the plugin world.
        drop(world);
        let channels: Vec<String> = kit.channels.iter().take(OUTPUTS).cloned().collect();
        let control = crate::drummix::Control::new();
        let mix = Some(crate::drummix::DrumMix::new(&channels, sample_rate as f32, control.clone()));
        let mut dg = DrumGizmo { instance, features, seq, outs: vec![vec![0.0; MAX_BLOCK]; OUTPUTS], pans, mix, raw: None, channels, sample_rate: sample_rate as f32, control, files, spread: None };
        dg.wait_ready(&kit.probe_notes(), block.clamp(1, MAX_BLOCK), timeout)?;
        dg.spread = Spread::new(kit, sample_rate);
        Ok(dg)
    }

    /// Waits until every instrument in `probes` sounds: DrumGizmo loads its instruments one
    /// after another in the background, and until one is in, its hits are silent. The first
    /// probe must answer within `timeout` (else the kit failed); one that never answers is
    /// logged and skipped.
    fn wait_ready(&mut self, probes: &[u8], b: usize, timeout: Duration) -> Result<(), String> {
        let (mut l, mut r) = (vec![0.0; b], vec![0.0; b]);
        let t0 = Instant::now();
        // What is still ringing from the last probe: a new hit must stand clear of it.
        let mut floor = 0.0f32;
        for (n, &probe) in probes.iter().enumerate() {
            let mut k = 0u32;
            let since = Instant::now();
            loop {
                let ev = [Event { at: 0, data: [0x99, probe, 8] }];
                self.run(if k.is_multiple_of(16) { &ev } else { &[] }, &mut l, &mut r);
                k += 1;
                let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
                if peak > (floor * 4.0).max(1e-7) {
                    break;
                }
                // Each later instrument gets 30 s past the one before (they load in turn).
                if t0.elapsed() > timeout || (n > 0 && since.elapsed() > Duration::from_secs(30)) {
                    if n == 0 {
                        return Err("the kit took too long to load".into());
                    }
                    log::warn!("DrumGizmo: note {probe} never sounded; its instrument may not have loaded");
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            // Let the probe ring out: until a quarter second of silence (at most 5 s).
            let mut quiet = 0;
            floor = 0.0;
            for _ in 0..(5 * 48_000 / b) {
                self.run(&[], &mut l, &mut r);
                floor = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
                quiet = if floor < 1e-6 { quiet + b } else { 0 };
                if quiet >= 12_000 {
                    break;
                }
            }
        }
        log::info!("DrumGizmo kit ready in {:.2} s ({} instruments checked)", t0.elapsed().as_secs_f64(), probes.len());
        Ok(())
    }

    /// The rock mix on (the default) or the mics summed flat, as recorded.
    /// The kit's mic channel names, in output order.
    pub fn channels(&self) -> &[String] {
        &self.channels
    }

    /// Starts keeping every mic's raw output (before any mix), for measurements.
    pub fn keep_raw(&mut self) {
        self.raw = Some(vec![Vec::new(); self.channels.len().clamp(1, OUTPUTS)]);
    }

    /// The raw mics kept since [`DrumGizmo::keep_raw`], one buffer per channel.
    pub fn take_raw(&mut self) -> Vec<Vec<f32>> {
        self.raw.take().unwrap_or_default()
    }

    pub fn set_mix(&mut self, on: bool) {
        self.mix = on.then(|| crate::drummix::DrumMix::new(&self.channels, self.sample_rate, self.control.clone()));
    }
}

impl Instrument for DrumGizmo {
    fn run(&mut self, events: &[Event], left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        let mut done = 0;
        let mut e = 0;
        while done < n {
            let c = (n - done).min(MAX_BLOCK);
            self.seq.clear();
            while e < events.len() && (events[e].at as usize) < done + c {
                let mut ev = events[e];
                let at = (ev.at as usize).saturating_sub(done) as i64;
                if let Some(s) = &mut self.spread {
                    if ev.is_choke() {
                        // The drum's copies ring too.
                        for spare in s.spares(ev.data[1]) {
                            let _ = self.seq.push_midi_event::<3>(at, self.features.midi_urid(), &[ev.data[0], *spare, ev.data[2]]);
                        }
                    }
                    ev.data[1] = s.note(ev.data, ev.at);
                }
                // A full sequence drops the rest of this block's notes.
                let _ = self.seq.push_midi_event::<3>(at, self.features.midi_urid(), &ev.data);
                e += 1;
            }
            let ports = livi::EmptyPortConnections::new().with_atom_sequence_inputs(std::iter::once(&self.seq)).with_audio_outputs(self.outs.iter_mut().map(|v| &mut v[..c]));
            // SAFETY: the buffers are ours and sized for `c`; the sequence was built with this
            // instance's URID map.
            if unsafe { self.instance.run(c, ports) }.is_err() {
                left[done..done + c].fill(0.0);
                right[done..done + c].fill(0.0);
            } else if let Some(mix) = &mut self.mix {
                let n = self.channels.len().clamp(1, OUTPUTS);
                if let Some(raw) = &mut self.raw {
                    for (keep, out) in raw.iter_mut().zip(&self.outs) {
                        keep.extend_from_slice(&out[..c]);
                    }
                }
                mix.run(&mut self.outs[..n], &mut left[done..done + c], &mut right[done..done + c], MIX_GAIN);
            } else {
                let (l, r) = (&mut left[done..done + c], &mut right[done..done + c]);
                l.fill(0.0);
                r.fill(0.0);
                for (out, pan) in self.outs.iter().zip(&self.pans) {
                    if pan[0] == 0.0 && pan[1] == 0.0 {
                        continue;
                    }
                    for i in 0..c {
                        l[i] += out[i] * pan[0];
                        r[i] += out[i] * pan[1];
                    }
                }
            }
            done += c;
        }
        if let Some(s) = &mut self.spread {
            s.clock += n as u64;
        }
    }

    fn mix_control(&self) -> Option<std::sync::Arc<crate::drummix::Control>> {
        Some(self.control.clone())
    }

    fn ui(&self) -> Option<UiTarget> {
        let (binary, bundle) = self.files.clone()?;
        Some(UiTarget { handle: self.instance.raw().instance().handle() as usize, plugin_uri: URI.into(), ui_uri: format!("{URI}#ui"), binary, bundle })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_repeats_play_the_spare_copies_and_slow_ones_the_drum() {
        let kit = Kit { name: "k".into(), file: "/k.xml".into(), midimap: None, channels: vec![], map: vec![(36, "Kick".into()), (38, "Snare".into())], spares: vec![(36, vec![24, 25])] };
        let mut s = Spread::new(&kit, 48_000).unwrap();
        let on = |s: &mut Spread, key, at| s.note([0x99, key, 100], at);
        // A run of four 3000 frames (62 ms) apart: the drum, both spares, the drum again.
        assert_eq!([0, 3000, 6000, 9000].map(|at| on(&mut s, 36, at)), [36, 24, 25, 36]);
        assert_eq!(on(&mut s, 38, 9100), 38, "a drum without spares is left alone");
        // An eighth note later (0.25 s) it is the drum itself; time carries over blocks.
        s.clock += 9000;
        assert_eq!(on(&mut s, 36, 12_000), 36);
        assert_eq!(on(&mut s, 36, 15_000), 24);
        assert_eq!(s.note([0x89, 36, 0], 15_100), 36, "note-offs pass");
        assert!(Spread::new(&Kit { spares: vec![], ..kit }, 48_000).is_none());
    }

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(b64(b""), "");
        assert_eq!(b64(b"f"), "Zg==");
        assert_eq!(b64(b"fo"), "Zm8=");
        assert_eq!(b64(b"foo"), "Zm9v");
        assert_eq!(b64(b"<config>"), "PGNvbmZpZz4=");
    }
}

//! Any LV2 instrument that takes MIDI and plays stereo: synths, organs, sampled pianos.
//!
//! Hosted in-process through livi, like the drum kit. The first MIDI input takes the notes,
//! the first two audio outputs are left and right (one output plays on both sides); any
//! other port is given a buffer and ignored. Sounds are set through control ports (by
//! symbol), a preset the plugin ships (by URI), or a MIDI program change.

use crate::{Event, Instrument, UiTarget};

/// The largest block a synth is run with; longer ones are split.
pub const MAX_BLOCK: usize = 8192;
/// Room for the MIDI of one block, and for what a plugin sends back.
const SEQ_BYTES: usize = 64 * 1024;

/// A control port of an instrument: one knob or switch.
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    pub symbol: String,
    pub name: String,
    pub value: f32,
    pub min: f32,
    pub max: f32,
}

/// A sound the plugin ships.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub uri: String,
    pub label: String,
}

pub struct Synth {
    instance: livi::Instance,
    features: std::sync::Arc<livi::Features>,
    uri: String,
    /// One per atom input; notes go to the first.
    seq_in: Vec<livi::event::LV2AtomSequence>,
    seq_out: Vec<livi::event::LV2AtomSequence>,
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
    cv_in: Vec<Vec<f32>>,
    cv_out: Vec<Vec<f32>>,
    controls: Vec<(String, String, livi::PortIndex, f32, f32)>,
    /// Parameter changes for the next block: (the parameter's id, its value).
    params: Vec<(u32, f32)>,
    /// The ids of what a parameter message is made of: an object, a "set", its property and
    /// value, and the types of those two.
    patch: [u32; 6],
    files: Option<(std::path::PathBuf, std::path::PathBuf)>,
}

/// The instruments installed (on the dev shell's `LV2_PATH`): (URI, name).
pub fn instruments() -> Vec<(String, String)> {
    let world = livi::World::new();
    let mut v: Vec<_> = world.iter_plugins().filter(|p| p.is_instrument()).map(|p| (p.uri(), p.name())).collect();
    v.sort();
    v
}

/// The presets `uri` ships, by label.
pub fn presets(uri: &str) -> Vec<Preset> {
    let world = livi::World::new();
    let Some(plugin) = world.plugin_by_uri(uri) else { return Vec::new() };
    let raw = world.raw();
    let class = raw.new_uri("http://lv2plug.in/ns/ext/presets#Preset");
    let label = raw.new_uri("http://www.w3.org/2000/01/rdf-schema#label");
    let mut out = Vec::new();
    if let Some(nodes) = plugin.raw().related(Some(&class)) {
        for node in nodes.iter() {
            let Some(u) = node.as_uri().map(str::to_string) else { continue };
            let _ = raw.load_resource(&node);
            let name = raw.find_nodes(Some(&node), &label, None).iter().next().and_then(|n| n.as_str().map(str::to_string));
            out.push(Preset { label: name.unwrap_or_else(|| u.clone()), uri: u });
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

impl Synth {
    /// Makes the instrument `uri`, optionally on one of its presets. Slow (a sampled piano
    /// reads its samples): run it off the audio thread. `offline` is for bounces.
    pub fn load(uri: &str, preset: Option<&str>, sample_rate: u32, offline: bool) -> Result<Synth, String> {
        let world = livi::World::new();
        let plugin = world.plugin_by_uri(uri).ok_or_else(|| format!("{uri} is not installed (instruments come with the dev shell's LV2_PATH)"))?;
        let name = plugin.name();
        let features = world.try_build_features(livi::FeaturesBuilder { min_block_length: 1, max_block_length: MAX_BLOCK }).map_err(|e| format!("{name}: {e:?}"))?;
        let ports: Vec<livi::Port> = plugin.ports().collect();
        // SAFETY: the instance is only ever run from one thread at a time (it moves to the
        // audio thread whole), with buffers of this struct sized for the block.
        let mut instance = unsafe { plugin.instantiate(features.clone(), sample_rate as f64) }.map_err(|e| format!("{name}: {e:?}"))?;
        if let Some(p) = preset {
            let node = world.raw().new_uri(p);
            let _ = world.raw().load_resource(&node);
            let state = world.state_from_uri(&features, p).map_err(|e| format!("{name}: preset {p}: {e:?}"))?;
            instance.restore_state(&state).map_err(|e| format!("{name}: preset {p}: {e:?}"))?;
        }
        let controls: Vec<_> = ports
            .iter()
            .filter(|p| p.port_type == livi::PortType::ControlInput)
            .map(|p| (p.symbol.clone(), p.name.clone(), p.index, p.min_value.unwrap_or(f32::NEG_INFINITY), p.max_value.unwrap_or(f32::INFINITY)))
            .collect();
        let c = instance.port_counts();
        let seq = |n: usize| (0..n).map(|_| livi::event::LV2AtomSequence::new(&features, SEQ_BYTES)).collect::<Vec<_>>();
        let buf = |n: usize| vec![vec![0.0f32; MAX_BLOCK]; n];
        let raw = plugin.raw();
        let files = raw.library_uri().and_then(|n| n.as_uri().and_then(crate::window::file_path)).zip(raw.bundle_uri().as_uri().and_then(crate::window::file_path));
        let mut s = Synth {
            seq_in: seq(c.atom_sequence_inputs),
            seq_out: seq(c.atom_sequence_outputs),
            ins: buf(c.audio_inputs),
            outs: buf(c.audio_outputs),
            cv_in: buf(c.cv_inputs),
            cv_out: buf(c.cv_outputs),
            instance,
            features,
            uri: uri.to_string(),
            controls,
            params: Vec::with_capacity(512),
            patch: [c"http://lv2plug.in/ns/ext/atom#Object", c"http://lv2plug.in/ns/ext/patch#Set", c"http://lv2plug.in/ns/ext/patch#property", c"http://lv2plug.in/ns/ext/patch#value", c"http://lv2plug.in/ns/ext/atom#URID", c"http://lv2plug.in/ns/ext/atom#Float"].map(|_| 0),
            files,
        };
        s.patch = [c"http://lv2plug.in/ns/ext/atom#Object", c"http://lv2plug.in/ns/ext/patch#Set", c"http://lv2plug.in/ns/ext/patch#property", c"http://lv2plug.in/ns/ext/patch#value", c"http://lv2plug.in/ns/ext/atom#URID", c"http://lv2plug.in/ns/ext/atom#Float"].map(|u| s.features.urid(u));
        if s.seq_in.is_empty() {
            return Err(format!("{name} takes no MIDI"));
        }
        if s.outs.is_empty() {
            return Err(format!("{name} has no audio output"));
        }
        // The usual names of an "offline render" switch.
        for sym in ["lv2_freewheel", "freeWheeling", "freeWheel", "freewheel"] {
            s.set(sym, if offline { 1.0 } else { 0.0 });
        }
        Ok(s)
    }

    /// Puts the instrument on a sound: LV2 state as Turtle, as [`Synth::state`] gives it.
    pub fn restore(&mut self, ttl: &str) -> Result<(), String> {
        let world = livi::World::new();
        let state = world.state_from_string(&self.features, ttl).map_err(|e| format!("state: {e:?}"))?;
        self.instance.restore_state(&state).map_err(|e| format!("state: {e:?}"))
    }

    /// Puts the instrument on a sound kept under one state key as text (`plain`) or, for
    /// plugins built with JUCE, as their own packed chunk.
    pub fn restore_value(&mut self, key: &str, value: &str) -> Result<(), String> {
        let text = value.replace('\\', "\\\\").replace('"', "\\\"");
        let ttl = format!(
            "@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n@prefix pset: <http://lv2plug.in/ns/ext/presets#> .\n@prefix state: <http://lv2plug.in/ns/ext/state#> .\n<urn:aquafire-studio:state> a pset:Preset ;\n lv2:appliesTo <{}> ;\n state:state [ <{key}> \"\"\"{text}\"\"\" ] .\n",
            self.uri
        );
        self.restore(&ttl)
    }

    /// Loads a patch file in the VST "fxp" wrapping (what OB-Xf and Surge XT ship their
    /// factory sounds as) into a JUCE-built plugin.
    pub fn load_fxp(&mut self, file: &std::path::Path) -> Result<(), String> {
        let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let chunk = fxp_chunk(&bytes).ok_or_else(|| format!("{} is not an fxp patch with a chunk", file.display()))?;
        let own = obxf_state(chunk);
        self.restore_value(&format!("{}:StateString", self.uri), &juce_base64(own.as_deref().unwrap_or(chunk)))
    }

    /// Everything the instrument is set to, as LV2 state (Turtle).
    /// Loads an Odin 2 patch file (the plugin keeps its state as one packed chunk).
    pub fn load_odin(&mut self, file: &std::path::Path) -> Result<(), String> {
        let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let state = odin_state(&bytes).ok_or_else(|| format!("{} is not an Odin 2 patch", file.display()))?;
        let ttl = format!(
            "@prefix atom: <http://lv2plug.in/ns/ext/atom#> .\n@prefix lv2: <http://lv2plug.in/ns/lv2core#> .\n@prefix pset: <http://lv2plug.in/ns/ext/presets#> .\n@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n@prefix state: <http://lv2plug.in/ns/ext/state#> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n<urn:aquafire-studio:state> a pset:Preset ;\n lv2:appliesTo <{}> ;\n state:state [ <urn:juce:stateBinary> [ a atom:Chunk ; rdf:value \"{}\"^^xsd:base64Binary ] ] .\n",
            self.uri,
            base64(&state)
        );
        self.restore(&ttl)
    }

    pub fn state(&self) -> Result<String, String> {
        self.instance.state().and_then(|s| s.to_string("urn:aquafire-studio:state")).map_err(|e| format!("{e:?}"))
    }

    /// The id this instance knows the parameter `uri` by, for [`Synth::set_param`].
    pub fn param(&self, uri: &str) -> u32 {
        std::ffi::CString::new(uri).map_or(0, |u| self.features.urid(&u))
    }

    /// Sets one of the plugin's parameters (an LV2 "patch:Set" message) at the start of the
    /// next block. Realtime-safe; with hundreds waiting, more are dropped.
    pub fn set_param(&mut self, id: u32, value: f32) {
        if self.params.len() < self.params.capacity() {
            self.params.push((id, value));
        }
    }

    /// The instrument's knobs and switches as they stand.
    pub fn controls(&self) -> Vec<Control> {
        self.controls.iter().map(|(symbol, name, i, min, max)| Control { symbol: symbol.clone(), name: name.clone(), value: self.instance.control_input(*i).unwrap_or(0.0), min: *min, max: *max }).collect()
    }

    /// Sets the control `symbol`; false when the instrument has none by that name.
    pub fn set(&mut self, symbol: &str, value: f32) -> bool {
        let Some(c) = self.controls.iter().find(|c| c.0 == symbol) else { return false };
        self.instance.set_control_input(c.2, value.clamp(c.3, c.4)).is_some()
    }
}

impl Instrument for Synth {
    fn run(&mut self, events: &[Event], left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        let (mut done, mut e) = (0, 0);
        while done < n {
            let c = (n - done).min(MAX_BLOCK);
            for s in &mut self.seq_in {
                s.clear();
            }
            for s in &mut self.seq_out {
                s.clear_as_chunk();
            }
            // Parameter changes first, all at the block's first frame: an object saying "set"
            // with two properties, which parameter and its value (each padded to 8 bytes).
            for (id, value) in self.params.drain(..) {
                let [object, set, property, val, urid, float] = self.patch;
                let mut b = [0u8; 56];
                let words = [0, set, property, 0, 4, urid, id, 0, val, 0, 4, float, value.to_bits(), 0];
                for (i, w) in words.iter().enumerate() {
                    b[i * 4..i * 4 + 4].copy_from_slice(&w.to_ne_bytes());
                }
                if let Ok(ev) = livi::event::LV2AtomEventBuilder::<56>::new(0, object, &b) {
                    let _ = self.seq_in[0].push_event(&ev);
                }
            }
            while e < events.len() && (events[e].at as usize) < done + c {
                let at = (events[e].at as usize).saturating_sub(done) as i64;
                // A full sequence drops the rest of this block's notes.
                let _ = self.seq_in[0].push_midi_event::<3>(at, self.features.midi_urid(), &events[e].data);
                e += 1;
            }
            let ports = livi::EmptyPortConnections::new()
                .with_audio_inputs(self.ins.iter().map(|v| &v[..c]))
                .with_audio_outputs(self.outs.iter_mut().map(|v| &mut v[..c]))
                .with_atom_sequence_inputs(self.seq_in.iter())
                .with_atom_sequence_outputs(self.seq_out.iter_mut())
                .with_cv_inputs(self.cv_in.iter().map(|v| &v[..c]))
                .with_cv_outputs(self.cv_out.iter_mut().map(|v| &mut v[..c]));
            // SAFETY: the buffers are ours and sized for `c`; the sequences were built with
            // this instance's URID map.
            let ok = unsafe { self.instance.run(c, ports) }.is_ok();
            let (l, r) = (&mut left[done..done + c], &mut right[done..done + c]);
            if ok {
                l.copy_from_slice(&self.outs[0][..c]);
                r.copy_from_slice(&self.outs[self.outs.len().min(2) - 1][..c]);
            } else {
                l.fill(0.0);
                r.fill(0.0);
            }
            done += c;
        }
    }

    fn ui(&self) -> Option<UiTarget> {
        let (binary, bundle) = self.files.clone()?;
        Some(UiTarget { handle: self.instance.raw().instance().handle() as usize, plugin_uri: self.uri.clone(), ui_uri: String::new(), binary, bundle })
    }
}

/// The plugin's own data inside an fxp patch file ("CcnK", size, "FPCh", version, plugin id
/// and version, program count, a 28-byte name, the chunk's size, the chunk).
pub fn fxp_chunk(b: &[u8]) -> Option<&[u8]> {
    if b.len() < 60 || &b[0..4] != b"CcnK" || &b[8..12] != b"FPCh" {
        return None;
    }
    let n = u32::from_be_bytes([b[56], b[57], b[58], b[59]]) as usize;
    b.get(60..60 + n)
}

/// OB-Xf keeps a patch file's settings on the XML's root, but its saved state wants them on a
/// `program` inside it: the state made from a patch file's chunk, or `None` when the chunk is
/// not such a patch (another plugin's, or already a state).
pub fn obxf_state(chunk: &[u8]) -> Option<Vec<u8>> {
    let xml = std::str::from_utf8(chunk.get(8..)?).ok()?.trim_end_matches('\0');
    if chunk.get(..4)? != b"VC2!" || xml.contains("single-program-format") {
        return None;
    }
    let from = xml.find("<OB-Xf ")? + 7;
    let attrs = xml.get(from..xml.rfind("/>")?)?;
    let version = attrs.split("ob-xf_version=\"").nth(1)?.split('"').next()?;
    let rest = attrs.replacen(&format!("ob-xf_version=\"{version}\""), "", 1);
    let state = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?> <OB-Xf ob-xf_version=\"{version}\" single-program-format=\"1\"><program {}/></OB-Xf>", rest.trim());
    let mut out = b"VC2!".to_vec();
    out.extend_from_slice(&(state.len() as u32 + 1).to_le_bytes());
    out.extend_from_slice(state.as_bytes());
    out.push(0);
    Some(out)
}

/// An Odin 2 patch file is the synth's settings as a packed tree (JUCE's `ValueTree`); its
/// saved state is the same tree as XML in a chunk. The state for a patch file, or `None` when
/// the bytes are not such a tree.
pub fn odin_state(file: &[u8]) -> Option<Vec<u8>> {
    struct Rd<'a>(&'a [u8]);
    impl Rd<'_> {
        fn take(&mut self, n: usize) -> Option<&[u8]> {
            let (a, b) = self.0.split_at_checked(n)?;
            self.0 = b;
            Some(a)
        }
        fn text(&mut self) -> Option<String> {
            let n = self.0.iter().position(|b| *b == 0)?;
            let s = std::str::from_utf8(self.take(n)?).ok()?.to_string();
            self.take(1)?;
            Some(s)
        }
        /// A count: how many bytes it takes, then the bytes, low first.
        fn count(&mut self) -> Option<usize> {
            let n = *self.take(1)?.first()? as usize;
            if n > 4 {
                return None;
            }
            Some(self.take(n)?.iter().rev().fold(0usize, |v, b| v << 8 | *b as usize))
        }
        fn value(&mut self) -> Option<String> {
            let n = self.count()?;
            if n == 0 {
                return Some(String::new());
            }
            let d = self.take(n)?;
            Some(match (d[0], &d[1..]) {
                (1, d) => i32::from_le_bytes(d.try_into().ok()?).to_string(),
                (2, _) => "1".into(),
                (3, _) => "0".into(),
                (4, d) => {
                    let x = f64::from_le_bytes(d.try_into().ok()?);
                    if x.is_finite() { format!("{x:?}") } else { "0.0".into() }
                }
                (5, d) => std::str::from_utf8(d).ok()?.trim_end_matches('\0').to_string(),
                (6, d) => i64::from_le_bytes(d.try_into().ok()?).to_string(),
                _ => String::new(),
            })
        }
        fn tree(&mut self, depth: usize, out: &mut String) -> Option<()> {
            let name = self.text()?;
            let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if depth > 8 || !plain(&name) {
                return None;
            }
            out.push_str(&format!("<{name}"));
            for _ in 0..self.count()? {
                let key = self.text()?;
                let val = self.value()?;
                if !plain(&key) {
                    return None;
                }
                let val = val.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\n', "&#10;").replace('\r', "&#13;");
                out.push_str(&format!(" {key}=\"{val}\""));
            }
            let kids = self.count()?;
            if kids == 0 {
                out.push_str("/>");
                return Some(());
            }
            out.push('>');
            for _ in 0..kids {
                self.tree(depth + 1, out)?;
            }
            out.push_str(&format!("</{name}>"));
            Some(())
        }
    }
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?> ");
    let mut rd = Rd(file);
    rd.tree(0, &mut xml)?;
    if !xml.contains("<Odin") || !xml.contains("<misc ") {
        return None;
    }
    let mut out = b"VC2!".to_vec();
    out.extend_from_slice(&(xml.len() as u32).to_le_bytes());
    out.extend_from_slice(xml.as_bytes());
    out.push(0);
    Some(out)
}

/// Base64 as everyone else writes it.
pub fn base64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { T[(v >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// JUCE's own base64 (`MemoryBlock::toBase64Encoding`): the size, a dot, then six bits a
/// character taken from the low bit up. It is how a JUCE plugin keeps its state in LV2.
pub fn juce_base64(data: &[u8]) -> String {
    const T: &[u8] = b".ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+";
    let mut s = format!("{}.", data.len());
    for i in 0..(data.len() * 8).div_ceil(6) {
        let mut v = 0u8;
        for k in 0..6 {
            let bit = i * 6 + k;
            if data.get(bit / 8).is_some_and(|b| b >> (bit % 8) & 1 == 1) {
                v |= 1 << k;
            }
        }
        s.push(T[v as usize] as char);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn juce_base64_matches_what_a_juce_plugin_writes() {
        // The first bytes of a JUCE XML chunk, as OB-Xf saves them.
        assert_eq!(juce_base64(b"VC2!"), "4.VMjLg.");
        assert_eq!(juce_base64(b""), "0.");
    }

    #[test]
    fn an_obxf_patch_becomes_a_state_with_its_settings_on_a_program() {
        let xml = "<?xml version=\"1.0\" ?><OB-Xf ob-xf_version=\"2025-11-14\" Volume=\"0.5\" programName=\"A\"/>\0";
        let mut chunk = b"VC2!".to_vec();
        chunk.extend_from_slice(&(xml.len() as u32).to_le_bytes());
        chunk.extend_from_slice(xml.as_bytes());
        let state = obxf_state(&chunk).unwrap();
        let text = std::str::from_utf8(&state[8..state.len() - 1]).unwrap();
        assert_eq!(text, "<?xml version=\"1.0\" encoding=\"UTF-8\"?> <OB-Xf ob-xf_version=\"2025-11-14\" single-program-format=\"1\"><program Volume=\"0.5\" programName=\"A\"/></OB-Xf>");
        assert_eq!(u32::from_le_bytes([state[4], state[5], state[6], state[7]]) as usize, text.len() + 1);
        assert_eq!(obxf_state(&state), None, "a state is left as it is");
        assert_eq!(obxf_state(b"sub3 something else"), None);
    }

    #[test]
    fn an_odin_patch_becomes_a_state_as_xml() {
        // Odin { PARAM { id: "amp_gain", value: 0.5 }, misc { legato: false, BPM: 120, patch_name: "A&B" } }
        let mut f = b"Odin\0\0\x01\x02".to_vec();
        f.extend_from_slice(b"PARAM\0\x01\x02id\0\x01\x0a\x05amp_gain\0value\0\x01\x09\x04");
        f.extend_from_slice(&0.5f64.to_le_bytes());
        f.push(0);
        f.extend_from_slice(b"misc\0\x01\x03legato\0\x01\x01\x03BPM\0\x01\x05\x01\x78\0\0\0patch_name\0\x01\x05\x05A&B\0\0");
        let state = odin_state(&f).unwrap();
        assert_eq!(&state[..4], b"VC2!");
        let text = std::str::from_utf8(&state[8..state.len() - 1]).unwrap();
        assert_eq!(text, "<?xml version=\"1.0\" encoding=\"UTF-8\"?> <Odin><PARAM id=\"amp_gain\" value=\"0.5\"/><misc legato=\"0\" BPM=\"120\" patch_name=\"A&amp;B\"/></Odin>");
        assert_eq!(u32::from_le_bytes([state[4], state[5], state[6], state[7]]) as usize, text.len());
        assert_eq!(odin_state(b"CcnK not a tree"), None);
        assert_eq!(odin_state(&f[..f.len() - 4]), None, "a file cut short");
    }

    #[test]
    fn base64_is_the_usual_one() {
        assert_eq!(base64(b"VC2!"), "VkMyIQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
    }

    #[test]
    fn fxp_chunk_is_found_after_the_header() {
        let mut f = Vec::new();
        f.extend_from_slice(b"CcnK\0\0\0\0FPCh");
        f.extend_from_slice(&[0; 44]);
        f.extend_from_slice(&3u32.to_be_bytes());
        f.extend_from_slice(b"abcd");
        assert_eq!(fxp_chunk(&f), Some(&b"abc"[..]));
        assert_eq!(fxp_chunk(b"nope"), None);
    }
}

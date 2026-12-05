//! The tape machine: CHOW Tape Model (`https://github.com/jatinchowdhury18/AnalogTapeModel`,
//! GPL-3, by Jatin Chowdhury), hosted in-process through livi like the instruments. It is
//! run offline over a whole piece of audio, so its delay is taken out again and its speed
//! does not matter to playback; while a track's tape is being changed it also runs as the
//! audio plays ([`Tape::stream`]).

use std::sync::Arc;

pub const URI: &str = "https://github.com/jatinchowdhury18/AnalogTapeModel";
const BLOCK: usize = 1024;
/// The most frames [`Tape::stream`] takes at a time.
pub const MAX_STREAM: usize = BLOCK;
const SEQ_BYTES: usize = 8192;

pub struct Tape {
    instance: livi::Instance,
    seq_in: Vec<livi::event::LV2AtomSequence>,
    seq_out: Vec<livi::event::LV2AtomSequence>,
    ins: Vec<Vec<f32>>,
    outs: Vec<Vec<f32>>,
    controls: Vec<(String, livi::PortIndex)>,
    latency: Option<livi::PortIndex>,
    _features: Arc<livi::Features>,
}

/// Whether the plugin is on this process's LV2_PATH (looked up once).
pub fn installed() -> bool {
    static FOUND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FOUND.get_or_init(|| livi::World::new().plugin_by_uri(URI).is_some())
}

impl Tape {
    pub fn load(sample_rate: u32) -> Result<Tape, String> {
        let world = livi::World::new();
        let plugin = world.plugin_by_uri(URI).ok_or("the tape machine (CHOW Tape Model) is not installed: it comes with the dev shell's LV2_PATH")?;
        let features = world.try_build_features(livi::FeaturesBuilder { min_block_length: 1, max_block_length: BLOCK }).map_err(|e| format!("tape: {e:?}"))?;
        let ports: Vec<livi::Port> = plugin.ports().collect();
        // SAFETY: the instance is only ever run from the one thread that owns this struct,
        // with buffers of this struct sized for the block.
        let instance = unsafe { plugin.instantiate(features.clone(), sample_rate as f64) }.map_err(|e| format!("tape: {e:?}"))?;
        let controls = ports.iter().filter(|p| p.port_type == livi::PortType::ControlInput).map(|p| (p.symbol.clone(), p.index)).collect();
        let latency = ports.iter().find(|p| p.port_type == livi::PortType::ControlOutput && p.symbol == "lv2_latency").map(|p| p.index);
        let c = instance.port_counts();
        if c.audio_inputs < 2 || c.audio_outputs < 2 {
            return Err("tape: not a stereo plugin".into());
        }
        let seq = |n: usize| (0..n).map(|_| livi::event::LV2AtomSequence::new(&features, SEQ_BYTES)).collect::<Vec<_>>();
        let buf = |n: usize| vec![vec![0.0f32; BLOCK]; n];
        let mut t = Tape { seq_in: seq(c.atom_sequence_inputs), seq_out: seq(c.atom_sequence_outputs), ins: buf(c.audio_inputs), outs: buf(c.audio_outputs), instance, controls, latency, _features: features };
        t.set("lv2_freewheel", 1.0);
        Ok(t)
    }

    /// A machine to run as audio plays ([`Tape::stream`]): its delay stays in, and it keeps
    /// to real time instead of taking as long as it likes.
    pub fn load_live(sample_rate: u32) -> Result<Tape, String> {
        let mut t = Tape::load(sample_rate)?;
        t.set("lv2_freewheel", 0.0);
        Ok(t)
    }

    /// Runs up to a block ([`MAX_STREAM`] frames) of `left` and `right` through the machine in
    /// place, as it comes out: late by [`Tape::latency`]. Realtime-safe. False if the plugin
    /// failed; the audio is then untouched.
    pub fn stream(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        let n = left.len().min(right.len()).min(BLOCK);
        self.ins[0][..n].copy_from_slice(&left[..n]);
        self.ins[1][..n].copy_from_slice(&right[..n]);
        if !self.block(n) {
            return false;
        }
        left[..n].copy_from_slice(&self.outs[0][..n]);
        right[..n].copy_from_slice(&self.outs[1][..n]);
        true
    }

    /// Sets a control by its symbol, as the plugin takes it: 0 to 1 across the control's range.
    pub fn set(&mut self, symbol: &str, value: f32) {
        if let Some((_, i)) = self.controls.iter().find(|(s, _)| s == symbol) {
            self.instance.set_control_input(*i, value.clamp(0.0, 1.0));
        }
    }

    /// The delay the plugin says it adds, in frames (known after the first block).
    pub fn latency(&self) -> usize {
        self.latency.and_then(|i| self.instance.control_output(i)).map(|v| v.max(0.0).round() as usize).unwrap_or(0)
    }

    fn block(&mut self, n: usize) -> bool {
        for s in &mut self.seq_in {
            s.clear();
        }
        for s in &mut self.seq_out {
            s.clear_as_chunk();
        }
        let ports = livi::EmptyPortConnections::new()
            .with_audio_inputs(self.ins.iter().map(|v| &v[..n]))
            .with_audio_outputs(self.outs.iter_mut().map(|v| &mut v[..n]))
            .with_atom_sequence_inputs(self.seq_in.iter())
            .with_atom_sequence_outputs(self.seq_out.iter_mut());
        // SAFETY: the buffers are ours and sized for `n`; the sequences were built with this
        // instance's URID map.
        unsafe { self.instance.run(n, ports) }.is_ok()
    }

    /// Runs `left` and `right` through the machine in place, in time with what went in (the
    /// plugin's delay is taken out). False if the plugin failed; the audio is then untouched.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        let n = left.len().min(right.len());
        let (mut out_l, mut out_r) = (Vec::with_capacity(n + 4 * BLOCK), Vec::with_capacity(n + 4 * BLOCK));
        let mut fed = 0;
        // Feed the audio, then silence until everything delayed has come out.
        while out_l.len() < n + self.latency() || fed < n {
            for (ch, src) in [&*left, &*right].into_iter().enumerate() {
                let have = n.saturating_sub(fed).min(BLOCK);
                self.ins[ch][..have].copy_from_slice(&src[fed.min(n)..fed.min(n) + have]);
                self.ins[ch][have..].fill(0.0);
            }
            if !self.block(BLOCK) {
                return false;
            }
            fed += BLOCK;
            out_l.extend_from_slice(&self.outs[0]);
            out_r.extend_from_slice(&self.outs[1]);
        }
        let d = self.latency();
        left[..n].copy_from_slice(&out_l[d..d + n]);
        right[..n].copy_from_slice(&out_r[d..d + n]);
        true
    }
}

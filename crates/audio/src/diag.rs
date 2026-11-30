//! Loopback diagnostics: with a cable from an output back into an input, play a steady tone and
//! count every glitch (crackle, dropout, discontinuity) in what comes back. Used to find the
//! smallest buffer an interface plays cleanly at, without relying on ears.
//!
//! Detection: a pure sine satisfies `x[n] = 2·cos(ω)·x[n−1] − x[n−2]`, so the prediction error
//! of the recording is just converter noise. A glitch makes it spike far above that noise.

use crate::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

const FREQ: f64 = 997.0;
const AMP: f32 = 0.1; // −20 dBFS: audible but not harsh if headphones are on

#[derive(Debug, Clone)]
pub struct GlitchReport {
    pub frames: u32,
    pub sample_rate: u32,
    pub seconds: f64,
    pub xruns: usize,
    /// Level of the returned tone (dBFS RMS); very low means the cable is not connected.
    pub level_db: f32,
    /// Robust noise level of the prediction error.
    pub noise: f32,
    pub glitches: Vec<f64>,
    /// Round trip measured from the first returned sample (frames), if a signal came back.
    pub out_ports: Vec<String>,
    pub in_port: String,
}

struct Rec {
    buf: Vec<f32>,
    pos: usize,
}

pub fn glitch_test(out_pattern: &str, in_pattern: &str, frames: u32, seconds: u32) -> Result<GlitchReport, Error> {
    // SAFETY: called before any other thread in this (diagnostic) process reads the environment.
    unsafe { std::env::set_var("PIPEWIRE_QUANTUM", format!("{frames}/48000")) };
    let (client, _) = jack::Client::new("aquafire-studio-glitch", jack::ClientOptions::NO_START_SERVER)?;
    let rate = client.sample_rate() as u32;
    let mut out_l = client.register_port("out_L", jack::AudioOut::default())?;
    let mut out_r = client.register_port("out_R", jack::AudioOut::default())?;
    let input = client.register_port("in_1", jack::AudioIn::default())?;
    let xruns = Arc::new(AtomicUsize::new(0));
    let recording = Arc::new(AtomicBool::new(false));
    let total = (seconds as usize) * rate as usize;
    let mut rec = Rec { buf: vec![0.0; total], pos: 0 };
    let rec_done = Arc::new(AtomicBool::new(false));
    let w = 2.0 * std::f64::consts::PI * FREQ / rate as f64;
    let mut phase = 0.0f64;
    let (rec_on, done) = (recording.clone(), rec_done.clone());
    let (tx, rx) = std::sync::mpsc::sync_channel::<Rec>(1);
    let mut sent = false;
    let process = jack::contrib::ClosureProcessHandler::new(move |_: &jack::Client, ps: &jack::ProcessScope| -> jack::Control {
        let o1 = out_l.as_mut_slice(ps);
        let o2 = out_r.as_mut_slice(ps);
        let inp = input.as_slice(ps);
        for k in 0..o1.len() {
            let v = (phase.sin() as f32) * AMP;
            phase += w;
            if phase > 2.0 * std::f64::consts::PI {
                phase -= 2.0 * std::f64::consts::PI;
            }
            o1[k] = v;
            o2[k] = v;
        }
        if rec_on.load(Ordering::Relaxed) && !sent {
            let n = inp.len().min(rec.buf.len() - rec.pos);
            rec.buf[rec.pos..rec.pos + n].copy_from_slice(&inp[..n]);
            rec.pos += n;
            if rec.pos == rec.buf.len() {
                // Hand the buffer over once; try_send never blocks.
                let full = std::mem::replace(&mut rec, Rec { buf: Vec::new(), pos: 0 });
                let _ = tx.try_send(full);
                sent = true;
                done.store(true, Ordering::Relaxed);
            }
        }
        jack::Control::Continue
    });
    struct N(Arc<AtomicUsize>);
    impl jack::NotificationHandler for N {
        fn xrun(&mut self, _: &jack::Client) -> jack::Control {
            self.0.fetch_add(1, Ordering::Relaxed);
            jack::Control::Continue
        }
    }
    let active = client.activate_async(N(xruns.clone()), process)?;
    let c = active.as_client();
    let me = c.name().to_string();
    let mut outs = c.ports(Some(out_pattern), Some("32 bit float mono audio"), jack::PortFlags::IS_INPUT);
    outs.sort();
    let mut ins = c.ports(Some(in_pattern), Some("32 bit float mono audio"), jack::PortFlags::IS_OUTPUT);
    ins.sort();
    for (src, dst) in [format!("{me}:out_L"), format!("{me}:out_R")].iter().zip(outs.iter()) {
        let _ = c.connect_ports_by_name(src, dst);
    }
    let in_port = ins.first().cloned().unwrap_or_default();
    if !in_port.is_empty() {
        let _ = c.connect_ports_by_name(&in_port, &format!("{me}:in_1"));
    }
    // Let the graph settle at the requested period, then record.
    std::thread::sleep(Duration::from_millis(1500));
    xruns.store(0, Ordering::Relaxed);
    let frames_now = c.buffer_size();
    recording.store(true, Ordering::Relaxed);
    let deadline = std::time::Instant::now() + Duration::from_secs(seconds as u64 + 5);
    while !rec_done.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let x = xruns.load(Ordering::Relaxed);
    let _ = active.deactivate();
    let rec = rx.try_recv().unwrap_or(Rec { buf: Vec::new(), pos: 0 });
    Ok(analyse(&rec.buf, rate, frames_now, x, outs, in_port))
}

fn analyse(x: &[f32], rate: u32, frames: u32, xruns: usize, out_ports: Vec<String>, in_port: String) -> GlitchReport {
    let n = x.len();
    let seconds = n as f64 / rate as f64;
    let rms = if n > 0 { (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / n as f64).sqrt() } else { 0.0 };
    let level_db = if rms > 0.0 { 20.0 * rms.log10() } else { -120.0 } as f32;
    let c = 2.0 * (2.0 * std::f64::consts::PI * FREQ / rate as f64).cos();
    let r: Vec<f32> = (2..n).map(|i| (x[i] as f64 - c * x[i - 1] as f64 + x[i - 2] as f64).abs() as f32).collect();
    let mut sorted = r.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = sorted.get(sorted.len() / 2).copied().unwrap_or(0.0);
    let noise = median * 1.4826;
    // A glitch: prediction error 12× the noise and at least 5% of the tone's RMS level
    // (scales with the loopback level, so a quiet cable path is still checked as finely).
    let threshold = (noise * 12.0).max(rms as f32 * 0.05);
    let mut glitches = Vec::new();
    let mut last = -1.0f64;
    for (i, v) in r.iter().enumerate() {
        if *v > threshold {
            let t = (i + 2) as f64 / rate as f64;
            if t - last > 0.02 {
                glitches.push(t);
            }
            last = t;
        }
    }
    GlitchReport { frames, sample_rate: rate, seconds, xruns, level_db, noise, glitches, out_ports, in_port }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, rate: u32) -> Vec<f32> {
        let w = 2.0 * std::f64::consts::PI * FREQ / rate as f64;
        (0..n).map(|i| ((i as f64 * w + 0.3).sin() * 0.2) as f32).collect()
    }

    #[test]
    fn clean_tone_has_no_glitches() {
        let r = analyse(&tone(48_000 * 3, 48_000), 48_000, 64, 0, vec![], String::new());
        assert!(r.glitches.is_empty(), "{:?}", r.glitches);
        assert!((r.level_db + 17.0).abs() < 0.5, "level {}", r.level_db);
    }

    #[test]
    fn dropouts_and_jumps_are_found() {
        let mut x = tone(48_000 * 3, 48_000);
        // A 64-sample dropout at 1 s and a 10-sample skip at 2 s.
        for v in &mut x[48_000..48_064] {
            *v = 0.0;
        }
        x.drain(96_000..96_010);
        let r = analyse(&x, 48_000, 64, 0, vec![], String::new());
        assert_eq!(r.glitches.len(), 2, "{:?}", r.glitches);
        assert!((r.glitches[0] - 1.0).abs() < 0.01 && (r.glitches[1] - 2.0).abs() < 0.01);
    }
}

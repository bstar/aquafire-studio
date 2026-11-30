//! M0 spike: can SoundCraft's CLAP and VST3 host crates load the plugins Aquafire Studio relies on,
//! process audio in small realtime-sized blocks, and open their editors on this desktop?
//!
//! Usage: `spike-plugin-host [--list] [--editor] [NAME-FILTER...]`
//! Without filters it tries the LSP parametric EQ and the Dragonfly plate reverb in both formats.

use soundcraft_dsp::Plugin;
use std::time::{Duration, Instant};

const RATE: f32 = 48_000.0;
const BLOCK: usize = 64;
const SECONDS: usize = 10;

struct Candidate {
    format: &'static str,
    id: String,
    name: String,
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let list = args.iter().any(|a| a == "--list");
    let editor = args.iter().any(|a| a == "--editor");
    let mut filters: Vec<String> = args.iter().filter(|a| !a.starts_with("--")).map(|a| a.to_lowercase()).collect();
    if filters.is_empty() {
        filters = vec!["parametric equalizer x8 stereo".into(), "dragonfly plate".into()];
    }

    let t = Instant::now();
    let clap = soundcraft_clap_host::scan();
    let clap_time = t.elapsed();
    let t = Instant::now();
    let vst3 = soundcraft_vst3_host::scan();
    let vst3_time = t.elapsed();
    println!("scan: {} CLAP plugins in {:.2?}, {} VST3 plugins in {:.2?}", clap.len(), clap_time, vst3.len(), vst3_time);

    let mut all: Vec<Candidate> = Vec::new();
    all.extend(clap.iter().map(|d| Candidate { format: "CLAP", id: d.id.clone(), name: d.name.clone() }));
    all.extend(vst3.iter().map(|d| Candidate { format: "VST3", id: d.id.clone(), name: d.name.clone() }));
    if list {
        for c in &all {
            println!("  {:4}  {}", c.format, c.name);
        }
    }

    let mut failures = 0;
    for f in &filters {
        let hits: Vec<&Candidate> = all.iter().filter(|c| c.name.to_lowercase().contains(f.as_str())).collect();
        if hits.is_empty() {
            println!("\n[{f}] no plugin matched");
            failures += 1;
            continue;
        }
        // One per format is enough.
        for format in ["CLAP", "VST3"] {
            if let Some(c) = hits.iter().find(|c| c.format == format) {
                if !run(c, editor) {
                    failures += 1;
                }
            }
        }
    }
    soundcraft_vst3_host::shutdown();
    std::process::exit(if failures == 0 { 0 } else { 1 });
}

/// Instantiates one plugin, processes SECONDS of audio in BLOCK-frame blocks, and reports timing.
fn run(c: &Candidate, editor: bool) -> bool {
    println!("\n[{}] {}", c.format, c.name);
    let t = Instant::now();
    let made: Result<Box<dyn Plugin>, String> = match c.format {
        "CLAP" => soundcraft_clap_host::instantiate(&c.id).map_err(|e| e.to_string()),
        _ => soundcraft_vst3_host::instantiate(&c.id).map_err(|e| e.to_string()),
    };
    let mut p = match made {
        Ok(p) => p,
        Err(e) => {
            println!("  FAIL instantiate: {e}");
            return false;
        }
    };
    p.prepare(RATE, BLOCK, 2);
    println!("  instantiated + prepared in {:.2?}; {} params; latency {} samples", t.elapsed(), p.info().params.len(), p.latency());

    // A 220 Hz tone with a decaying envelope every half second, so reverbs have something to ring.
    let mut io = vec![vec![0.0f32; BLOCK]; 2];
    let blocks = (RATE as usize * SECONDS) / BLOCK;
    let budget = Duration::from_secs_f64(BLOCK as f64 / RATE as f64);
    let (mut worst, mut total) = (Duration::ZERO, Duration::ZERO);
    let (mut in_energy, mut out_energy, mut bad) = (0.0f64, 0.0f64, 0usize);
    for b in 0..blocks {
        for i in 0..BLOCK {
            let n = b * BLOCK + i;
            let phase = (n % 24_000) as f32 / RATE;
            let s = (2.0 * std::f32::consts::PI * 220.0 * n as f32 / RATE).sin() * (-phase * 8.0).exp() * 0.5;
            io[0][i] = s;
            io[1][i] = s;
            in_energy += (s * s) as f64 * 2.0;
        }
        let t = Instant::now();
        p.process(&mut io, BLOCK);
        let dt = t.elapsed();
        total += dt;
        worst = worst.max(dt);
        for ch in &io {
            for &v in ch {
                if !v.is_finite() {
                    bad += 1;
                } else {
                    out_energy += (v * v) as f64;
                }
            }
        }
    }
    let avg = total / blocks as u32;
    let ratio_db = 10.0 * (out_energy.max(1e-20) / in_energy.max(1e-20)).log10();
    println!(
        "  {} blocks of {BLOCK}: avg {:.1?} ({:.1}% of the {:.2?} budget), worst {:.1?}; out/in energy {:+.1} dB; non-finite samples {bad}",
        blocks, avg, avg.as_secs_f64() / budget.as_secs_f64() * 100.0, budget, worst, ratio_db
    );
    let passes_audio = out_energy > 0.0 && bad == 0;
    println!("  {}", if passes_audio { "OK audio" } else { "FAIL audio (silent or non-finite output)" });

    let mut ok = passes_audio;
    if editor {
        match p.open_editor() {
            Ok(()) => {
                println!("  editor opened; keeping it up for 8 s");
                let mut handle = p.editor();
                let until = Instant::now() + Duration::from_secs(8);
                while Instant::now() < until {
                    if let Some(h) = handle.as_mut() {
                        let changes = h.idle();
                        for (id, v) in changes {
                            println!("  editor changed param {id} = {v}");
                        }
                    }
                    std::thread::sleep(Duration::from_millis(16));
                }
                p.close_editor();
                println!("  OK editor");
            }
            Err(e) => {
                println!("  FAIL editor: {e}");
                ok = false;
            }
        }
    }
    ok
}

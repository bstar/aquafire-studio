//! Tries an LV2 instrument out: lists what is installed, its presets and controls, or plays
//! a short phrase through it into a WAV file.
//!
//!   try_synth list
//!   try_synth info URI
//!   try_synth play URI OUT.wav [preset=URI] [program=N] [phrase=keys|organ|piano] [SYMBOL=VALUE ...]

use aquafire_studio_plugins::synth::{self, Synth};
use aquafire_studio_plugins::{Event, Instrument, keys};

const SR: u32 = 48_000;

/// (start s, length s, note, velocity).
fn phrase(kind: &str) -> Vec<(f64, f64, u8, u8)> {
    let mut v = Vec::new();
    let mut chord = |at: f64, len: f64, notes: &[u8], vel: u8| notes.iter().for_each(|n| v.push((at, len, *n, vel)));
    match kind {
        "organ" => {
            chord(0.0, 2.0, &[48, 60, 64, 67, 72], 100);
            chord(2.0, 2.0, &[53, 60, 65, 69, 72], 100);
            chord(4.0, 2.0, &[55, 59, 62, 67, 74], 100);
            for (i, n) in [72u8, 74, 76, 77, 79, 81, 83, 84, 83, 81, 79, 77, 76, 74, 72, 67].iter().enumerate() {
                chord(6.0 + i as f64 * 0.125, 0.11, &[*n], 110);
            }
            chord(8.0, 3.0, &[36, 48, 60, 64, 67, 72, 76], 110);
        }
        "piano" => {
            for (b, root) in [48u8, 45, 41, 43].iter().enumerate() {
                for (i, step) in [0u8, 7, 12, 16, 19, 16, 12, 7].iter().enumerate() {
                    chord(b as f64 * 2.0 + i as f64 * 0.25, 0.6, &[root + step], 70 + (i as u8 % 4) * 12);
                }
                chord(b as f64 * 2.0, 1.9, &[root - 12], 85);
            }
            chord(8.0, 3.5, &[36, 48, 55, 60, 64, 67, 72], 112);
        }
        _ => {
            // Stabs, a held pad and a lead line.
            let stabs: [(f64, [u8; 3]); 8] = [(0.0, [67, 71, 74]), (0.75, [67, 72, 76]), (1.5, [65, 69, 72]), (2.25, [65, 69, 72]), (3.0, [67, 71, 74]), (3.75, [67, 72, 76]), (4.5, [65, 69, 72]), (5.0, [60, 64, 67])];
            for (at, n) in stabs {
                chord(at, 0.42, &n, 115);
                chord(at, 0.42, &[n[0] - 24], 115);
            }
            chord(6.0, 3.0, &[48, 55, 60, 64, 67, 71], 90);
            for (i, n) in [72u8, 76, 79, 84, 83, 79, 76, 72].iter().enumerate() {
                chord(9.0 + i as f64 * 0.2, 0.18, &[*n], 105);
            }
        }
    }
    v
}

fn wav(path: &str, l: &[f32], r: &[f32]) -> std::io::Result<()> {
    let mut b = Vec::with_capacity(44 + l.len() * 4);
    let data = (l.len() * 4) as u32;
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&SR.to_le_bytes());
    b.extend_from_slice(&(SR * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for (a, c) in l.iter().zip(r) {
        for s in [a, c] {
            b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
    }
    std::fs::write(path, b)
}

/// Plays a phrase through `s` into the WAV file `out`.
fn render(s: &mut dyn Instrument, out: &str, wait: f64, program: Option<u8>, phrase_name: &str) -> Result<(), String> {
    let block = 512usize;
    let (mut l, mut r) = (vec![0.0f32; block], vec![0.0f32; block]);
    // Let it settle (and load, where it loads in the background).
    let wait: f64 = wait;
    let t0 = std::time::Instant::now();
    let mut first = program.map(|p| vec![Event { at: 0, data: [0xc0, p & 0x7f, 0] }]).unwrap_or_default();
    while t0.elapsed().as_secs_f64() < wait {
        s.run(&first, &mut l, &mut r);
        first.clear();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let notes = phrase(phrase_name);
    let mut ev: Vec<(u64, [u8; 3])> = Vec::new();
    for (at, len, n, vel) in &notes {
        ev.push(((at * SR as f64) as u64, [0x90, *n, *vel]));
        ev.push((((at + len) * SR as f64) as u64, [0x80, *n, 0]));
    }
    ev.sort();
    let total = (notes.iter().map(|n| n.0 + n.1).fold(0.0, f64::max) + 2.5) * SR as f64;
    let (mut ol, mut or, mut i, mut pos) = (Vec::new(), Vec::new(), 0, 0u64);
    while (pos as f64) < total {
        let mut now = Vec::new();
        while i < ev.len() && ev[i].0 < pos + block as u64 {
            now.push(Event { at: (ev[i].0 - pos) as u32, data: ev[i].1 });
            i += 1;
        }
        s.run(&now, &mut l, &mut r);
        ol.extend_from_slice(&l);
        or.extend_from_slice(&r);
        pos += block as u64;
    }
    let peak = ol.iter().chain(&or).fold(0.0f32, |m, v| m.max(v.abs()));
    let rms = (ol.iter().map(|v| (v * v) as f64).sum::<f64>() / ol.len().max(1) as f64).sqrt();
    println!("{out}: {:.1} s, peak {:.1} dB, rms {:.1} dB", ol.len() as f64 / SR as f64, 20.0 * peak.max(1e-9).log10(), 20.0 * rms.max(1e-9).log10());
    wav(out, &ol, &or).map_err(|e| e.to_string())?;
    Ok(())
}

fn main() -> Result<(), String> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("list") => synth::instruments().iter().for_each(|(u, n)| println!("{n}\t{u}")),
        Some("info") => {
            let uri = a.get(1).ok_or("info URI")?;
            let s = Synth::load(uri, None, SR, true)?;
            let c = s.controls();
            println!("{} controls", c.len());
            c.iter().take(400).for_each(|c| println!("  {}\t{}\t{} ({}..{})", c.symbol, c.name, c.value, c.min, c.max));
            let p = synth::presets(uri);
            println!("{} presets", p.len());
            p.iter().for_each(|p| println!("  {}\t{}", p.label, p.uri));
        }
        Some("state") => {
            let s = Synth::load(a.get(1).ok_or("state URI")?, None, SR, true)?;
            println!("{}", s.state()?);
        }
        Some("keys") => {
            // try_synth keys organ|obxf|surge OUT.wav [sound=NAME] [ID=VALUE ...] [live:ID=VALUE ...]
            let usage = "keys organ|obxf|surge OUT.wav|list|knobs [sound=NAME] [ID=VALUE ...] [live:ID=VALUE ...]";
            let kind = a.get(1).and_then(|k| aquafire_studio_model::KeysSynth::find(k)).ok_or(usage)?;
            let out = a.get(2).ok_or(usage)?;
            let opt = |k: &str| a[3..].iter().find_map(|x| x.strip_prefix(&format!("{k}=")).map(str::to_string));
            let sound = opt("sound").map(|n| keys::find_sound(kind, &n).map(|s| s.id.clone()).ok_or(format!("no sound {n}"))).transpose()?.unwrap_or_default();
            if out == "list" {
                for s in keys::sounds(kind) {
                    println!("{}", s.id);
                }
                return Ok(());
            }
            if out == "knobs" {
                let v = keys::values(kind, &sound, &Default::default())?;
                for (k, v) in keys::knobs(kind).iter().zip(v) {
                    println!("{:28} {:8.3}  {} / {} {:?}", k.id, v, k.group, k.name, k.positions);
                }
                return Ok(());
            }
            let (mut set, mut live) = (std::collections::BTreeMap::new(), Vec::new());
            for kv in &a[3..] {
                let Some((k, v)) = kv.split_once('=') else { continue };
                if ["sound", "phrase", "wait"].contains(&k) {
                    continue;
                }
                let v: f32 = v.parse().map_err(|_| format!("{kv}: not a number"))?;
                match k.strip_prefix("live:") {
                    Some(id) => live.push((keys::knobs(kind).iter().position(|k| k.id == id).ok_or(format!("no knob {id}"))? as u16, v)),
                    None => {
                        set.insert(k.to_string(), v);
                    }
                }
            }
            let mut s = keys::open(kind, &sound, &set, SR, true)?;
            // As in the app: a control moves once the keyboard has been playing a while.
            let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
            for _ in 0..100 {
                s.run(&[], &mut l, &mut r);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            for (i, v) in live {
                s.tweak(i, v);
            }
            render(s.as_mut(), out, opt("wait").and_then(|w| w.parse().ok()).unwrap_or(0.5), None, &opt("phrase").unwrap_or_default())?;
        }
        Some("play") => {
            let (uri, out) = (a.get(1).ok_or("play URI OUT.wav")?, a.get(2).ok_or("play URI OUT.wav")?);
            let opt = |k: &str| a[3..].iter().find_map(|x| x.strip_prefix(&format!("{k}=")).map(str::to_string));
            let mut s = Synth::load(uri, opt("preset").as_deref(), SR, true)?;
            if let Some(f) = opt("fxp") {
                s.load_fxp(std::path::Path::new(&f))?;
            }
            if let Some(f) = opt("text") {
                let (key, file) = f.split_once('@').ok_or("text=KEY@FILE")?;
                s.restore_value(key, &std::fs::read_to_string(file).map_err(|e| e.to_string())?)?;
            }
            for kv in &a[3..] {
                if let Some((k, v)) = kv.split_once('=') {
                    if !["preset", "program", "phrase", "wait", "fxp", "text"].contains(&k) && !s.set(k, v.parse().map_err(|_| format!("{kv}: not a number"))?) {
                        return Err(format!("no control {k}"));
                    }
                }
            }
            render(&mut s, out, opt("wait").and_then(|w| w.parse().ok()).unwrap_or(0.5), opt("program").and_then(|p| p.parse::<u8>().ok()), &opt("phrase").unwrap_or_default())?;
        }
        _ => return Err("try_synth list | info URI | play URI OUT.wav [preset=URI] [program=N] [phrase=keys|organ|piano] [wait=S] [SYMBOL=VALUE ...]".into()),
    }
    Ok(())
}

//! Renders a MIDI part through a kit offline, with the rock mix and flat, to WAV files, and with
//! each kind of reverb at 30 % (`verb_room.wav`…).
//! `RAW=dir` instead keeps the kit's raw mics in `dir` (rendered once) and runs the mix alone over
//! them for each kit mix in `SETS=a.json,b.json` (`OUT_DIR/a.wav`…): the same hits every time,
//! so two results differ only by their settings.
//! `cargo run --release -p aquafire-studio-engine --example drum_mix -- KIT.xml PART.mid OUT_DIR [BPM] [BAR1_S] [FROM_S] [SECONDS]`
use aquafire_studio_plugins::{Event, Instrument};
use std::time::Duration;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let kit_file = std::path::Path::new(&a[1]);
    let out = std::path::Path::new(&a[3]);
    let bpm: f64 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(121.0);
    let bar1: f64 = a.get(5).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let from: f64 = a.get(6).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let secs: f64 = a.get(7).and_then(|s| s.parse().ok()).unwrap_or(30.0);
    let kit = aquafire_studio_plugins::find_kits(kit_file.parent().unwrap().parent().unwrap()).into_iter().find(|k| k.file == kit_file).expect("kit");
    let notes = aquafire_studio_engine::midi::read_notes(std::path::Path::new(&a[2])).unwrap();
    let sr = 48_000u32;
    let f0 = (from * sr as f64) as u64;
    let n = (secs * sr as f64) as usize;
    let frames: Vec<(u64, u8, u8)> = notes.iter().map(|x| (((bar1 + x.beat * 60.0 / bpm) * sr as f64) as u64, x.key, x.vel)).filter(|x| x.0 >= f0 && x.0 < f0 + n as u64).map(|x| (x.0 - f0, x.1, x.2)).collect();
    if let Ok(dir) = std::env::var("RAW") {
        return raw(std::path::Path::new(&dir), &kit, &frames, n, sr, out);
    }
    let mut dg = aquafire_studio_plugins::drumgizmo::DrumGizmo::load(&kit, sr, 8192, true, Duration::from_secs(300)).unwrap();
    let control = dg.mix_control().unwrap();
    let mut runs: Vec<(String, bool, Option<usize>)> = vec![("mixed".into(), true, None), ("flat".into(), false, None)];
    for (i, k) in aquafire_studio_plugins::drummix::KINDS.iter().enumerate() {
        runs.push((format!("verb_{}", k.to_lowercase()), true, Some(i)));
    }
    runs.push(("dry2".into(), true, None));
    // `ONLY=dry2` (or any one name) renders just that pass.
    if let Ok(only) = std::env::var("ONLY") {
        runs.retain(|r| r.0 == only);
    }
    for (name, on, verb) in runs {
        let mut set = aquafire_studio_plugins::drummix::Settings::default();
        // `MIX=file.json` (a song's kit mix, as in the song file) is used for every pass.
        if let Ok(f) = std::env::var("MIX") {
            let m: aquafire_studio_model::KitMix = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
            set = aquafire_studio_engine::instrument::mix_of(&m);
        }
        if let Some(kind) = verb {
            let (decay, pre) = [(0.8, 5.0), (1.6, 15.0), (2.8, 25.0), (1.3, 10.0), (0.3, 0.0)][kind];
            let amount = std::env::var("VERB_AMOUNT").ok().and_then(|s| s.parse().ok()).unwrap_or(0.3);
            set.reverb = [amount, decay, pre, 0.5, kind as f32];
        }
        control.set_all(set);
        // A fresh mix for each run (no tails from the last).
        dg.set_mix(on);
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        let (mut i, mut k) = (0, 0);
        let mut ev = Vec::new();
        while i < n {
            let c = 8192.min(n - i);
            ev.clear();
            while k < frames.len() && frames[k].0 < (i + c) as u64 {
                ev.push(Event { at: (frames[k].0 - i as u64) as u32, data: [0x99, frames[k].1, frames[k].2] });
                k += 1;
            }
            dg.run(&ev, &mut l[i..i + c], &mut r[i..i + c]);
            i += c;
        }
        let spec = hound::WavSpec { channels: 2, sample_rate: sr, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let mut w = hound::WavWriter::create(out.join(format!("{name}.wav")), spec).unwrap();
        for j in 0..n {
            w.write_sample(l[j]).unwrap();
            w.write_sample(r[j]).unwrap();
        }
        w.finalize().unwrap();
        println!("{name}: done");
    }
}

fn raw(dir: &std::path::Path, kit: &aquafire_studio_plugins::Kit, frames: &[(u64, u8, u8)], n: usize, sr: u32, out: &std::path::Path) {
    let (wav, names) = (dir.join("raw.wav"), dir.join("channels.txt"));
    if !wav.exists() {
        std::fs::create_dir_all(dir).unwrap();
        let mut dg = aquafire_studio_plugins::drumgizmo::DrumGizmo::load(kit, sr, 8192, true, Duration::from_secs(300)).unwrap();
        dg.keep_raw();
        let (mut l, mut r) = (vec![0.0f32; 8192], vec![0.0f32; 8192]);
        let (mut i, mut k) = (0, 0);
        let mut ev = Vec::new();
        while i < n {
            let c = 8192.min(n - i);
            ev.clear();
            while k < frames.len() && frames[k].0 < (i + c) as u64 {
                ev.push(Event { at: (frames[k].0 - i as u64) as u32, data: [0x99, frames[k].1, frames[k].2] });
                k += 1;
            }
            dg.run(&ev, &mut l[..c], &mut r[..c]);
            i += c;
        }
        let mics = dg.take_raw();
        let spec = hound::WavSpec { channels: mics.len() as u16, sample_rate: sr, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let mut w = hound::WavWriter::create(&wav, spec).unwrap();
        for j in 0..n {
            for m in &mics {
                w.write_sample(m[j]).unwrap();
            }
        }
        w.finalize().unwrap();
        std::fs::write(&names, dg.channels()[..mics.len()].join("\n")).unwrap();
        println!("raw mics kept in {}", wav.display());
    }
    let channels: Vec<String> = std::fs::read_to_string(&names).unwrap().lines().map(str::to_string).collect();
    let mut rd = hound::WavReader::open(&wav).unwrap();
    let all: Vec<f32> = rd.samples::<f32>().map(|x| x.unwrap()).collect();
    let n = all.len() / channels.len();
    for f in std::env::var("SETS").unwrap_or_default().split(',').filter(|f| !f.is_empty()) {
        let f = std::path::Path::new(f);
        // "setup:big_room" is that whole-kit setup; "setup:own" the kit as recorded.
        let m: aquafire_studio_model::KitMix = match f.to_str().and_then(|x| x.strip_prefix("setup:")) {
            Some(id) => aquafire_studio_model::KitSetup::find(id).map(|k| k.mix(&channels, &Default::default())).unwrap_or_default(),
            None => serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap(),
        };
        let f = std::path::PathBuf::from(f.to_string_lossy().replace("setup:", "setup_"));
        let f = f.as_path();
        let control = aquafire_studio_plugins::drummix::Control::new();
        control.set_all(aquafire_studio_engine::instrument::mix_of(&m));
        let mut mix = aquafire_studio_plugins::drummix::DrumMix::new(&channels, sr as f32, control);
        let (mut l, mut r) = (vec![0.0f32; n], vec![0.0f32; n]);
        let mut bufs: Vec<Vec<f32>> = vec![vec![0.0; 8192]; channels.len()];
        let mut i = 0;
        while i < n {
            let c = 8192.min(n - i);
            for (ch, b) in bufs.iter_mut().enumerate() {
                for j in 0..c {
                    b[j] = all[(i + j) * channels.len() + ch];
                }
            }
            mix.run(&mut bufs, &mut l[i..i + c], &mut r[i..i + c], 0.9);
            i += c;
        }
        let spec = hound::WavSpec { channels: 2, sample_rate: sr, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let name = f.file_stem().unwrap().to_string_lossy();
        let mut w = hound::WavWriter::create(out.join(format!("{name}.wav")), spec).unwrap();
        for j in 0..n {
            w.write_sample(l[j]).unwrap();
            w.write_sample(r[j]).unwrap();
        }
        w.finalize().unwrap();
        println!("{name}: done");
    }
}

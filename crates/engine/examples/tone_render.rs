//! Plays a clean guitar recording through a saved tone, offline, to measure a tone.
//! `cargo run --release -p aquafire-studio-engine --example tone_render -- ALBUM TONE DI.wav OUT.wav [BPM] [FROM_S] [LEN_S]`
//! Nothing is saved: the album's tones and the rig file are only read.
use aquafire_studio_project::{Audio, read_wav, write_wav};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let num = |i: usize, d: f64| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let mut rig = aquafire_studio_engine::tone::ToneRig::new(Path::new(&a[1]).to_path_buf(), false);
    rig.set_bpm(num(5, 120.0));
    println!("{}", rig.open(&a[2]).expect("tone"));
    let _ = rig.set_monitor(Some(true), Some(0.0));
    let mut p = rig.take_processor().expect("processor");
    let di = read_wav(Path::new(&a[3])).expect("DI");
    let sr = di.sample_rate as f64;
    let from = (num(6, 0.0) * sr) as usize;
    let len = ((num(7, 1e9) * sr) as usize).min(di.channels[0].len().saturating_sub(from));
    let x = &di.channels[0][from..from + len];
    let (mut l, mut r) = (vec![0.0; len], vec![0.0; len]);
    for ((i, lo), ro) in x.chunks(128).zip(l.chunks_mut(128)).zip(r.chunks_mut(128)) {
        p.process(i, lo, ro);
    }
    write_wav(Path::new(&a[4]), &Audio { sample_rate: di.sample_rate, channels: vec![l, r] }).expect("write");
}

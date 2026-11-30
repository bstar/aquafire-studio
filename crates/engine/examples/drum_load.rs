//! Times DrumGizmo block by block on a real part, paced like the audio thread.
//! `cargo run --release -p aquafire-studio-engine --example drum_load -- KIT.xml PART.mid [BLOCK] [BPM] [BAR1_S]`
use aquafire_studio_plugins::{Event, Instrument};
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let kit_file = std::path::Path::new(&a[1]);
    let block: usize = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(128);
    let bpm: f64 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(121.0);
    let bar1: f64 = a.get(5).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let kit = aquafire_studio_plugins::find_kits(kit_file.parent().unwrap().parent().unwrap()).into_iter().find(|k| k.file == kit_file).expect("kit");
    let notes = aquafire_studio_engine::midi::read_notes(std::path::Path::new(&a[2])).unwrap();
    let sr = 48_000.0;
    let frames: Vec<(u64, u8, u8)> = notes.iter().map(|n| (((bar1 + n.beat * 60.0 / bpm) * sr) as u64, n.key, n.vel)).collect();
    let mut dg = aquafire_studio_plugins::drumgizmo::DrumGizmo::load(&kit, sr as u32, block, false, Duration::from_secs(120)).unwrap();
    let (mut l, mut r) = (vec![0.0; block], vec![0.0; block]);
    let end = frames.last().unwrap().0 + 4 * sr as u64;
    let budget = block as f64 / sr;
    let bar_s = 240.0 / bpm;
    let mut per_bar: Vec<(f64, u32)> = Vec::new();
    let (mut all, mut over, mut k) = (Vec::new(), 0u32, 0usize);
    let t0 = Instant::now();
    let mut pos = 0u64;
    let mut ev = Vec::new();
    while pos < end {
        ev.clear();
        while k < frames.len() && frames[k].0 < pos + block as u64 {
            ev.push(Event { at: (frames[k].0 - pos) as u32, data: [0x99, frames[k].1, frames[k].2] });
            k += 1;
        }
        let s = Instant::now();
        dg.run(&ev, &mut l, &mut r);
        let d = s.elapsed().as_secs_f64();
        all.push(d);
        let bar = (((pos as f64 / sr) - bar1) / bar_s).floor().max(0.0) as usize + 1;
        if per_bar.len() < bar {
            per_bar.resize(bar, (0.0, 0));
        }
        let e = &mut per_bar[bar - 1];
        e.0 = e.0.max(d);
        if d > budget * 0.5 {
            e.1 += 1;
            over += 1;
        }
        pos += block as u64;
        // Real-time pacing, so DrumGizmo's disk streaming runs at the speed it would live.
        let due = t0 + Duration::from_secs_f64(pos as f64 / sr);
        if let Some(w) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(w);
        }
    }
    all.sort_by(f64::total_cmp);
    let q = |p: f64| all[((all.len() - 1) as f64 * p) as usize] * 1e6;
    println!("block {block}: budget {:.0} µs; median {:.0} µs, p99 {:.0} µs, p99.9 {:.0} µs, max {:.0} µs; {over} blocks over half the budget", budget * 1e6, q(0.5), q(0.99), q(0.999), q(1.0));
    let mut worst: Vec<(usize, f64, u32)> = per_bar.iter().enumerate().map(|(i, e)| (i + 1, e.0, e.1)).collect();
    worst.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (b, m, n) in worst.iter().take(12) {
        println!("  bar {b:3}: slowest {:.0} µs, {n} blocks over half", m * 1e6);
    }
}

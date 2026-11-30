//! Prints the notes found in a drum recording: `drums FILE.wav BPM BAR1_S [first-last,...]`.
use aquafire_studio_analysis::drums;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut r = hound::WavReader::open(&a[1]).unwrap();
    let spec = r.spec();
    let ch = spec.channels as usize;
    let mut chans = vec![Vec::new(); ch];
    for (i, s) in r.samples::<i16>().enumerate() {
        chans[i % ch].push(s.unwrap() as f32 / 32768.0);
    }
    let mut p = drums::Params::new(a[2].parse().unwrap(), a[3].parse().unwrap(), 4);
    if let Some(r) = a.get(4).filter(|r| r.as_str() != "auto") {
        p.ride = Some(r.split(',').filter(|x| !x.is_empty()).map(|x| { let (f, l) = x.split_once('-').unwrap(); (f.parse().unwrap(), l.parse().unwrap()) }).collect());
    }
    let t = std::time::Instant::now();
    let (notes, report) = drums::transcribe(&chans, spec.sample_rate, &p);
    eprintln!("{} notes in {:.1} s; kick {:+.1} ms ({} off grid), snare {:+.1} ms ({} off grid); ride {:?}", notes.len(), t.elapsed().as_secs_f32(), report.kick_offset_ms, report.kick_off_grid, report.snare_offset_ms, report.snare_off_grid, report.ride);
    for b in &report.blocks {
        eprintln!("  bars {:>3}-{:<3} level {:6.1} ring {:6.1} {}", b.first_bar, b.last_bar, b.level, b.ring, if b.ride { "ride" } else { "" });
    }
    for h in notes {
        println!("{:.6} {} {}", h.t, h.key, h.vel);
    }
}

//! M5 spike: load a DrumGizmo kit through aquafire-studio-plugins and play a few notes into a WAV.
//! `cargo run -p spike-drumgizmo -- <drumkit.xml> <out.wav> [offline 0|1]`
use aquafire_studio_plugins::Event;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let offline = a.get(3).map(|s| s == "1").unwrap_or(false);
    let t0 = Instant::now();
    let mut dg = aquafire_studio_plugins::open_kit(a[1].as_ref(), 48_000, 64, offline).expect("load");
    println!("loaded in {:?}", t0.elapsed());
    const B: usize = 64;
    let (mut l, mut r) = (vec![0f32; B], vec![0f32; B]);
    let mut wav = hound::WavWriter::create(&a[2], hound::WavSpec { channels: 2, sample_rate: 48000, bits_per_sample: 32, sample_format: hound::SampleFormat::Float }).unwrap();
    let hits = [(0usize, 36u8), (24000, 38), (48000, 36), (72000, 38), (96000, 49), (96000, 36), (144000, 42), (150000, 42), (156000, 42)];
    let (mut peak, mut worst) = (0f32, std::time::Duration::ZERO);
    for blk in 0..(48000 * 6 / B) {
        let f = blk * B;
        let ev: Vec<Event> = hits.iter().filter(|(at, _)| *at >= f && *at < f + B).map(|(at, n)| Event { at: (at - f) as u32, data: [0x99, *n, 110] }).collect();
        let t = Instant::now();
        dg.run(&ev, &mut l, &mut r);
        let dt = t.elapsed(); worst = worst.max(dt); if dt.as_micros() > 500 { println!("block {blk} (frame {f}) {dt:?} events {}", ev.len()); }
        for i in 0..B {
            peak = peak.max(l[i].abs()).max(r[i].abs());
            wav.write_sample(l[i]).unwrap();
            wav.write_sample(r[i]).unwrap();
        }
    }
    wav.finalize().unwrap();
    println!("peak {peak:.3} ({:.1} dBFS); slowest 64-frame block {worst:?}", 20.0 * peak.log10());
}

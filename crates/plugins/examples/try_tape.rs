//! Measures the tape machine: how fast it runs, its delay, its level and harmonics on a sine,
//! and its frequency response.
//!
//!   try_tape [SYMBOL=VALUE ...]      (values 0 to 1, as the plugin takes them)

use aquafire_studio_plugins::tape::Tape;

const SR: u32 = 48_000;

fn tone(buf: &[f32], hz: f64) -> f64 {
    let (mut re, mut im) = (0.0f64, 0.0f64);
    for (i, s) in buf.iter().enumerate() {
        let p = 2.0 * std::f64::consts::PI * hz * i as f64 / SR as f64;
        re += *s as f64 * p.cos();
        im += *s as f64 * p.sin();
    }
    2.0 * (re * re + im * im).sqrt() / buf.len() as f64
}
fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}
fn sine(hz: f64, level_db: f64, secs: f64) -> Vec<f32> {
    let a = 10f64.powf(level_db / 20.0);
    (0..(secs * SR as f64) as usize).map(|i| (a * (2.0 * std::f64::consts::PI * hz * i as f64 / SR as f64).sin()) as f32).collect()
}

fn main() {
    let sets: Vec<(String, f32)> = std::env::args().skip(1).filter_map(|a| a.split_once('=').map(|(k, v)| (k.to_string(), v.parse().unwrap()))).collect();
    let make = || {
        let mut t = Tape::load(SR).unwrap();
        for (k, v) in &sets {
            t.set(k, *v);
        }
        t
    };
    // Speed and delay.
    let mut t = make();
    let mut l = sine(220.0, -12.0, 20.0);
    let mut r = l.clone();
    let at = std::time::Instant::now();
    assert!(t.process(&mut l, &mut r));
    let took = at.elapsed().as_secs_f64();
    println!("20 s in {:.2} s ({:.0}x real time), delay {} frames", took, 20.0 / took, t.latency());
    // A click, to see it comes out where it went in.
    let mut t = make();
    let mut l = vec![0.0f32; SR as usize];
    l[24_000] = 0.5;
    let mut r = l.clone();
    t.process(&mut l, &mut r);
    let peak = l.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap();
    println!("click at 24000 comes out at {} ({:.3})", peak.0, peak.1);
    // Level and harmonics.
    for level in [-30.0, -18.0, -12.0, -6.0, 0.0] {
        let mut t = make();
        let mut l = sine(220.0, level, 2.0);
        let mut r = l.clone();
        t.process(&mut l, &mut r);
        let b = &l[SR as usize..];
        let f = tone(b, 220.0);
        println!("220 Hz at {level:>5} dB: out {:>6.1} dB, 2nd {:>6.1}, 3rd {:>6.1}, 5th {:>6.1} dB below", db(f), db(tone(b, 440.0) / f), db(tone(b, 660.0) / f), db(tone(b, 1100.0) / f));
    }
    // Frequency response at a low level.
    let mut line = String::from("response at -24 dB:");
    for hz in [40.0, 80.0, 150.0, 400.0, 1000.0, 3000.0, 6000.0, 10000.0, 15000.0] {
        let mut t = make();
        let mut l = sine(hz, -24.0, 1.0);
        let mut r = l.clone();
        t.process(&mut l, &mut r);
        line += &format!(" {hz}:{:+.1}", db(tone(&l[SR as usize / 2..], hz)) + 24.0);
    }
    println!("{line}");
}

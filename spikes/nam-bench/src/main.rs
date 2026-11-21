//! M0 spike: how much of a 64-frame realtime budget does one NAM amp take with nam-rs?
//!
//! Usage: `spike-nam-bench MODEL.nam [MODEL.nam...]`
//! Feeds 20 s of a decaying guitar-like tone through each model in 64- and 128-frame blocks.

use nam_rs::{Model, NamModel};
use std::time::{Duration, Instant};

const RATE: f64 = 48_000.0;
const SECONDS: usize = 20;

fn main() {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: spike-nam-bench MODEL.nam [MODEL.nam...]");
        std::process::exit(2);
    }
    for path in &paths {
        let t = Instant::now();
        let file = match NamModel::from_file(path) {
            Ok(f) => f,
            Err(e) => {
                println!("{path}: FAIL parse: {e}");
                continue;
            }
        };
        let mut model = match Model::from_nam(&file) {
            Ok(m) => m,
            Err(e) => {
                println!("{path}: FAIL build: {e}");
                continue;
            }
        };
        println!(
            "\n{}: loaded in {:.1?}; expects {:?} Hz; receptive field {} samples",
            std::path::Path::new(path).file_name().unwrap().to_string_lossy(),
            t.elapsed(),
            file.expected_sample_rate(),
            model.receptive_field()
        );
        let mut warm = vec![0.0f32; model.receptive_field()];
        model.process_buffer(&mut warm);

        for block in [64usize, 128] {
            let blocks = (RATE as usize * SECONDS) / block;
            let budget = Duration::from_secs_f64(block as f64 / RATE);
            let mut buf = vec![0.0f32; block];
            let (mut total, mut worst) = (Duration::ZERO, Duration::ZERO);
            let mut over = 0usize;
            let mut peak = 0.0f32;
            let mut bad = 0usize;
            for b in 0..blocks {
                for (i, s) in buf.iter_mut().enumerate() {
                    let n = b * block + i;
                    let ph = (n % 24_000) as f64 / RATE;
                    let f = 82.41 * if (n / 24_000) % 2 == 0 { 1.0 } else { 1.498 }; // E2 and B2
                    *s = ((2.0 * std::f64::consts::PI * f * n as f64 / RATE).sin() * (-ph * 5.0).exp() * 0.3) as f32;
                }
                let t = Instant::now();
                model.process_buffer(&mut buf);
                let dt = t.elapsed();
                total += dt;
                worst = worst.max(dt);
                if dt > budget / 2 {
                    over += 1;
                }
                for &v in &buf {
                    if v.is_finite() {
                        peak = peak.max(v.abs());
                    } else {
                        bad += 1;
                    }
                }
            }
            let avg = total / blocks as u32;
            println!(
                "  {block:>3}-frame blocks: avg {:>7.1?} = {:>5.1}% of {:.2?}; worst {:>7.1?}; blocks over 50% budget {over}/{blocks}; out peak {peak:.3}; non-finite {bad}",
                avg,
                avg.as_secs_f64() / budget.as_secs_f64() * 100.0,
                budget,
                worst
            );
        }
    }
}

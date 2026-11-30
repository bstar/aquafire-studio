//! Which bars of a song are the same music: a pitch-class picture of every bar, compared.
//! Used to find a phrase's length and a bar that can stand in for a missing one.

use rustfft::{FftPlanner, num_complex::Complex};

/// Steps a bar is cut into; each gets its own picture, so the order of notes in a bar counts.
const STEPS: usize = 16;
const FFT: usize = 4096;

/// One row per bar of `mono`, which starts on a bar line: the strength of the 12 pitch classes
/// (55 Hz–2 kHz) in each of 16 steps.
pub fn bar_pictures(mono: &[f32], sample_rate: u32, bar_frames: f64, bars: usize) -> Vec<Vec<f32>> {
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT);
    let sr = sample_rate as f32;
    let class: Vec<Option<usize>> = (0..FFT / 2)
        .map(|k| {
            let hz = k as f32 * sr / FFT as f32;
            (55.0..=2000.0).contains(&hz).then(|| ((12.0 * (hz / 440.0).log2()).round() as i64).rem_euclid(12) as usize)
        })
        .collect();
    let mut buf = vec![Complex::new(0.0f32, 0.0); FFT];
    (0..bars)
        .map(|b| {
            let mut row = vec![0.0f32; STEPS * 12];
            for st in 0..STEPS {
                let (a, z) = ((b as f64 + st as f64 / STEPS as f64) * bar_frames, (b as f64 + (st + 1) as f64 / STEPS as f64) * bar_frames);
                let (a, n) = (a as usize, ((z - a) as usize).min(FFT));
                for (i, c) in buf.iter_mut().enumerate() {
                    let x = if i < n { mono.get(a + i).copied().unwrap_or(0.0) } else { 0.0 };
                    let w = if n > 1 { 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (n - 1) as f32).cos() } else { 0.0 };
                    *c = Complex::new(x * w, 0.0);
                }
                fft.process(&mut buf);
                for (k, c) in class.iter().enumerate() {
                    if let Some(c) = c {
                        row[st * 12 + c] += buf[k].norm();
                    }
                }
            }
            row.iter_mut().for_each(|x| *x = x.sqrt());
            row
        })
        .collect()
}

/// How alike every pair of bars is, 1 = the same music. What all the bars share (the key, a
/// drone) is taken out first, so bars of one song don't all look alike.
pub fn likeness(pictures: &[Vec<f32>]) -> Vec<Vec<f32>> {
    let n = pictures.len();
    let dims = pictures.first().map_or(0, |p| p.len());
    let mean: Vec<f32> = (0..dims).map(|d| pictures.iter().map(|p| p[d]).sum::<f32>() / n.max(1) as f32).collect();
    let centred: Vec<Vec<f32>> = pictures.iter().map(|p| p.iter().zip(&mean).map(|(x, m)| x - m).collect()).collect();
    let norm: Vec<f32> = centred.iter().map(|p| p.iter().map(|x| x * x).sum::<f32>().sqrt()).collect();
    (0..n)
        .map(|i| {
            (0..n)
                .map(|j| {
                    let d = norm[i] * norm[j];
                    if d < 1e-9 { 0.0 } else { centred[i].iter().zip(&centred[j]).map(|(a, b)| a * b).sum::<f32>() / d }
                })
                .collect()
        })
        .collect()
}

/// Level in dB of the first 30 ms and of the first two seconds of `mono`.
pub fn opening_db(mono: &[f32], sample_rate: u32) -> (f32, f32) {
    let db = |x: &[f32]| if x.is_empty() { -120.0 } else { (10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32 + 1e-12).log10()).max(-120.0) };
    let sr = sample_rate as usize;
    (db(&mono[..(sr * 3 / 100).min(mono.len())]), db(&mono[..(sr * 2).min(mono.len())]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(notes: &[f32], sr: u32, frames: usize) -> Vec<f32> {
        (0..frames).map(|i| { let hz = notes[i * notes.len() / frames]; (std::f32::consts::TAU * hz * i as f32 / sr as f32).sin() * 0.5 }).collect()
    }

    #[test]
    fn a_repeated_bar_is_found_among_others_in_the_same_key() {
        let (sr, frames) = (44_100, 44_100);
        let (a, b, c) = ([110.0, 165.0, 220.0, 165.0], [147.0, 220.0, 147.0, 196.0], [131.0, 131.0, 196.0, 262.0]);
        let mono: Vec<f32> = [a, a, b, c, a, a, b, c].iter().flat_map(|n| bar(n, sr, frames)).collect();
        let like = likeness(&bar_pictures(&mono, sr, frames as f64, 8));
        assert!(like[0][4] > 0.9 && like[2][6] > 0.9, "{:?}", like[0]);
        assert!(like[0][2] < 0.5 && like[0][3] < 0.5 && like[2][3] < 0.5, "{:?}", like[0]);
    }

    #[test]
    fn a_cut_opening_is_at_full_level_at_once() {
        let x = bar(&[110.0], 44_100, 88_200);
        let (first, two) = opening_db(&x, 44_100);
        assert!((first - two).abs() < 3.0);
    }
}

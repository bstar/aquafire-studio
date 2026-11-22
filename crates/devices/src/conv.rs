//! Cab impulse responses: loading, level matching, alignment, and a low-latency convolver.

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::path::Path;
use std::sync::Arc;

/// Partition length. Blocks that are a multiple of it are convolved with no added latency.
pub const PARTITION: usize = 32;
/// Longest IR kept (about 170 ms at 48 kHz; cab IRs are mostly much shorter).
pub const MAX_IR: usize = 8192;

#[derive(Debug, thiserror::Error)]
pub enum IrError {
    #[error("{0}: {1}")]
    Read(String, hound::Error),
    #[error("{0}: the file is empty")]
    Empty(String),
}

/// Reads an impulse response (any WAV format, first channel), resamples it to `sr`, trims it to
/// [`MAX_IR`] with a short fade, and scales it to unity energy so IRs swap at the same level.
pub fn load_ir(path: &Path, sr: u32) -> Result<Vec<f32>, IrError> {
    let name = path.display().to_string();
    let mut r = hound::WavReader::open(path).map_err(|e| IrError::Read(name.clone(), e))?;
    let spec = r.spec();
    let ch = spec.channels.max(1) as usize;
    let all: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>().map_err(|e| IrError::Read(name.clone(), e))?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<Result<_, _>>().map_err(|e| IrError::Read(name.clone(), e))?
        }
    };
    let mono: Vec<f32> = all.chunks(ch).map(|f| f[0]).collect();
    if mono.is_empty() {
        return Err(IrError::Empty(name));
    }
    let mut ir = if spec.sample_rate == sr { mono } else { resample(&mono, spec.sample_rate, sr) };
    trim(&mut ir);
    normalize(&mut ir);
    Ok(ir)
}

/// Windowed-sinc resampling, for short files loaded off the audio thread.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    let ratio = to as f64 / from as f64;
    let n = (x.len() as f64 * ratio).ceil() as usize;
    let cutoff = ratio.min(1.0) * 0.95;
    let half = 24i64;
    (0..n)
        .map(|i| {
            let t = i as f64 / ratio;
            let c = t.floor() as i64;
            let mut acc = 0.0;
            for k in (c - half + 1)..=(c + half) {
                if k < 0 || k as usize >= x.len() {
                    continue;
                }
                let d = t - k as f64;
                let sinc = if d.abs() < 1e-9 { cutoff } else { (std::f64::consts::PI * d * cutoff).sin() / (std::f64::consts::PI * d) };
                let w = 0.5 + 0.5 * (std::f64::consts::PI * d / half as f64).cos();
                acc += x[k as usize] as f64 * sinc * w;
            }
            acc as f32
        })
        .collect()
}

fn trim(ir: &mut Vec<f32>) {
    ir.truncate(MAX_IR);
    let fade = 240.min(ir.len());
    let n = ir.len();
    for i in 0..fade {
        ir[n - fade + i] *= 1.0 - (i as f32 + 1.0) / fade as f32;
    }
}

/// Unity energy: white noise comes out at the level it went in.
pub fn normalize(ir: &mut [f32]) {
    let e: f32 = ir.iter().map(|v| v * v).sum::<f32>().sqrt();
    if e > 1e-9 {
        for v in ir.iter_mut() {
            *v /= e;
        }
    }
}

/// Shifts (and if needed flips) `b` so it lines up with `a`: the lag and polarity with the
/// strongest correlation within ±2.5 ms. Blending two mics of one cab then adds instead of
/// comb-filtering. Returns the lag applied in samples.
pub fn align(a: &[f32], b: &mut Vec<f32>) -> i64 {
    let max_lag = 120i64;
    let len = a.len().min(b.len()).min(2048) as i64;
    let mut best = (0i64, 0f32);
    for lag in -max_lag..=max_lag {
        let mut s = 0.0;
        for i in 0..len {
            let j = i + lag;
            if j >= 0 && j < b.len() as i64 {
                s += a[i as usize] * b[j as usize];
            }
        }
        if s.abs() > best.1.abs() {
            best = (lag, s);
        }
    }
    let (lag, s) = best;
    // b[i + lag] matches a[i]: drop `lag` samples from the front (or pad when negative).
    if lag > 0 {
        b.drain(..lag as usize);
    } else if lag < 0 {
        b.splice(0..0, std::iter::repeat_n(0.0, (-lag) as usize));
        b.truncate(MAX_IR);
    }
    if s < 0.0 {
        for v in b.iter_mut() {
            *v = -*v;
        }
    }
    lag
}

/// Uniformly partitioned overlap-save convolution. Built off the audio thread; `process` never
/// allocates.
pub struct Convolver {
    p: usize,
    n: usize,
    bins: usize,
    parts: usize,
    /// IR partitions' spectra, `parts × bins`.
    h: Vec<Complex32>,
    /// Spectra of recent input blocks (frequency-domain delay line), `parts × bins`.
    fdl: Vec<Complex32>,
    head: usize,
    /// The last two input blocks.
    input: Vec<f32>,
    buf: Vec<Complex32>,
    acc: Vec<Complex32>,
    scratch: Vec<Complex32>,
    fft: Arc<dyn Fft<f32>>,
    ifft: Arc<dyn Fft<f32>>,
    /// For blocks that are not a multiple of the partition (adds one partition of latency).
    fill: usize,
    fifo: Vec<f32>,
    fifo_out: Vec<f32>,
}

impl Convolver {
    pub fn new(ir: &[f32]) -> Convolver {
        let p = PARTITION;
        let n = 2 * p;
        let bins = p + 1;
        let parts = ir.len().div_ceil(p).max(1);
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(n);
        let ifft = planner.plan_fft_inverse(n);
        let scratch_len = fft.get_inplace_scratch_len().max(ifft.get_inplace_scratch_len());
        let mut h = vec![Complex32::default(); parts * bins];
        let mut buf = vec![Complex32::default(); n];
        let mut scratch = vec![Complex32::default(); scratch_len];
        for k in 0..parts {
            buf.fill(Complex32::default());
            for (i, v) in ir.iter().skip(k * p).take(p).enumerate() {
                buf[i].re = *v;
            }
            fft.process_with_scratch(&mut buf, &mut scratch);
            // Fold in the inverse transform's 1/n.
            for (d, s) in h[k * bins..(k + 1) * bins].iter_mut().zip(&buf) {
                *d = *s / n as f32;
            }
        }
        Convolver {
            p,
            n,
            bins,
            parts,
            h,
            fdl: vec![Complex32::default(); parts * bins],
            head: 0,
            input: vec![0.0; n],
            buf,
            acc: vec![Complex32::default(); bins],
            scratch,
            fft,
            ifft,
            fill: 0,
            fifo: vec![0.0; p],
            fifo_out: vec![0.0; p],
        }
    }

    /// Convolves one partition in place.
    fn partition(&mut self, io: &mut [f32]) {
        let (p, n, bins) = (self.p, self.n, self.bins);
        self.input.copy_within(p..n, 0);
        self.input[p..].copy_from_slice(io);
        for (b, x) in self.buf.iter_mut().zip(&self.input) {
            *b = Complex32::new(*x, 0.0);
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        self.head = (self.head + self.parts - 1) % self.parts;
        self.fdl[self.head * bins..(self.head + 1) * bins].copy_from_slice(&self.buf[..bins]);
        self.acc.fill(Complex32::default());
        for k in 0..self.parts {
            let slot = (self.head + k) % self.parts;
            let x = &self.fdl[slot * bins..(slot + 1) * bins];
            let h = &self.h[k * bins..(k + 1) * bins];
            for ((a, x), h) in self.acc.iter_mut().zip(x).zip(h) {
                *a += x * h;
            }
        }
        self.buf[..bins].copy_from_slice(&self.acc);
        for i in 1..p {
            self.buf[n - i] = self.acc[i].conj();
        }
        self.ifft.process_with_scratch(&mut self.buf, &mut self.scratch);
        for (o, b) in io.iter_mut().zip(&self.buf[p..]) {
            *o = b.re;
        }
    }

    pub fn process(&mut self, io: &mut [f32]) {
        if self.fill == 0 && io.len().is_multiple_of(self.p) {
            for c in io.chunks_exact_mut(self.p) {
                self.partition(c);
            }
            return;
        }
        for s in io.iter_mut() {
            self.fifo[self.fill] = *s;
            *s = self.fifo_out[self.fill];
            self.fill += 1;
            if self.fill == self.p {
                self.fill = 0;
                let mut blk = std::mem::take(&mut self.fifo);
                self.partition(&mut blk);
                self.fifo_out.copy_from_slice(&blk);
                self.fifo = blk;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(x: &[f32], h: &[f32]) -> Vec<f32> {
        (0..x.len()).map(|i| (0..h.len()).filter(|&k| k <= i).map(|k| x[i - k] * h[k]).sum()).collect()
    }

    #[test]
    fn convolver_matches_direct_convolution_with_no_latency() {
        let h: Vec<f32> = (0..300).map(|i| ((i * 37 % 101) as f32 / 50.0 - 1.0) * (-(i as f32) / 80.0).exp()).collect();
        let x: Vec<f32> = (0..2048).map(|i| (i * 13 % 29) as f32 / 14.0 - 1.0).collect();
        let want = direct(&x, &h);
        let mut c = Convolver::new(&h);
        let mut got = x.clone();
        for blk in got.chunks_mut(64) {
            c.process(blk);
        }
        for (a, b) in got.iter().zip(&want) {
            assert!((a - b).abs() < 1e-3, "{a} vs {b}");
        }
    }

    #[test]
    fn odd_blocks_work_one_partition_late() {
        let h = vec![1.0, 0.5, 0.25];
        let x: Vec<f32> = (0..500).map(|i| (i as f32 * 0.1).sin()).collect();
        let want = direct(&x, &h);
        let mut c = Convolver::new(&h);
        let mut got = x.clone();
        for blk in got.chunks_mut(20) {
            c.process(blk);
        }
        for i in PARTITION..500 {
            assert!((got[i] - want[i - PARTITION]).abs() < 1e-4);
        }
    }

    #[test]
    fn align_finds_lag_and_polarity() {
        let a: Vec<f32> = (0..400).map(|i| ((i * 7 % 23) as f32 - 11.0) * (-(i as f32) / 60.0).exp()).collect();
        let mut b: Vec<f32> = std::iter::repeat_n(0.0, 17).chain(a.iter().map(|v| -v)).collect();
        assert_eq!(align(&a, &mut b), 17);
        for i in 0..300 {
            assert!((a[i] - b[i]).abs() < 1e-6);
        }
    }

    #[test]
    fn resampling_keeps_a_tone() {
        let x: Vec<f32> = (0..4410).map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 44_100.0).sin()).collect();
        let y = resample(&x, 44_100, 48_000);
        assert!((y.len() as i64 - 4800).abs() <= 1);
        for (i, v) in y.iter().enumerate().skip(100).take(4500) {
            let want = (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin();
            assert!((v - want).abs() < 0.02, "{i}: {v} vs {want}");
        }
    }
}

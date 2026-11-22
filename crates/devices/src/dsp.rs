//! Small filters shared by the devices.

use std::f32::consts::PI;

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub fn gain_to_db(g: f32) -> f32 {
    20.0 * g.max(1e-9).log10()
}

/// Biquad coefficients (RBJ cookbook), normalised so a0 = 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coefs {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
}

impl Default for Coefs {
    fn default() -> Coefs {
        Coefs::IDENTITY
    }
}

impl Coefs {
    pub const IDENTITY: Coefs = Coefs { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0 };

    fn norm(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Coefs {
        Coefs { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0 }
    }

    fn w(sr: f32, f: f32) -> (f32, f32) {
        let w0 = 2.0 * PI * f.clamp(5.0, sr * 0.49) / sr;
        (w0.cos(), w0.sin())
    }

    pub fn highpass(sr: f32, f: f32, q: f32) -> Coefs {
        let (c, s) = Coefs::w(sr, f);
        let a = s / (2.0 * q);
        Coefs::norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    pub fn lowpass(sr: f32, f: f32, q: f32) -> Coefs {
        let (c, s) = Coefs::w(sr, f);
        let a = s / (2.0 * q);
        Coefs::norm((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }

    pub fn peaking(sr: f32, f: f32, q: f32, db: f32) -> Coefs {
        if db.abs() < 0.01 {
            return Coefs::IDENTITY;
        }
        let (c, s) = Coefs::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / (2.0 * q);
        Coefs::norm(1.0 + al * a, -2.0 * c, 1.0 - al * a, 1.0 + al / a, -2.0 * c, 1.0 - al / a)
    }

    /// Shelf slope 1.
    pub fn low_shelf(sr: f32, f: f32, db: f32) -> Coefs {
        if db.abs() < 0.01 {
            return Coefs::IDENTITY;
        }
        let (c, s) = Coefs::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / 2.0 * 2f32.sqrt();
        let sa = 2.0 * a.sqrt() * al;
        Coefs::norm(
            a * ((a + 1.0) - (a - 1.0) * c + sa),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - sa),
            (a + 1.0) + (a - 1.0) * c + sa,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - sa,
        )
    }

    pub fn high_shelf(sr: f32, f: f32, db: f32) -> Coefs {
        if db.abs() < 0.01 {
            return Coefs::IDENTITY;
        }
        let (c, s) = Coefs::w(sr, f);
        let a = 10f32.powf(db / 40.0);
        let al = s / 2.0 * 2f32.sqrt();
        let sa = 2.0 * a.sqrt() * al;
        Coefs::norm(
            a * ((a + 1.0) + (a - 1.0) * c + sa),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - sa),
            (a + 1.0) - (a - 1.0) * c + sa,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - sa,
        )
    }

    /// Magnitude response at `f`, for tests and the UI's EQ curve.
    pub fn magnitude(&self, sr: f32, f: f32) -> f32 {
        let w = 2.0 * PI * f / sr;
        let (c1, s1, c2, s2) = (w.cos(), w.sin(), (2.0 * w).cos(), (2.0 * w).sin());
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
    }
}

/// Transposed direct form II, so coefficients can change between blocks without blowing up.
#[derive(Debug, Clone, Copy, Default)]
pub struct Biquad {
    z1: f32,
    z2: f32,
}

impl Biquad {
    #[inline]
    pub fn run(&mut self, c: &Coefs, x: f32) -> f32 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    pub fn process(&mut self, c: &Coefs, io: &mut [f32]) {
        if *c == Coefs::IDENTITY {
            return;
        }
        for s in io {
            *s = self.run(c, *s);
        }
    }

    pub fn reset(&mut self) {
        *self = Biquad::default();
    }
}

/// One-pole coefficient for a time constant, per sample.
pub fn one_pole(sr: f32, ms: f32) -> f32 {
    if ms <= 0.0 { 0.0 } else { (-1.0 / (ms * 0.001 * sr)).exp() }
}

/// The 5 Hz DC blocker the NAM plugin puts after a capture.
#[derive(Debug, Clone, Copy, Default)]
pub struct DcBlock {
    x1: f32,
    y1: f32,
}

impl DcBlock {
    pub fn process(&mut self, r: f32, io: &mut [f32]) {
        for s in io {
            let y = *s - self.x1 + r * self.y1;
            self.x1 = *s;
            self.y1 = y;
            *s = y;
        }
    }
}

pub fn dc_coef(sr: f32) -> f32 {
    1.0 - 2.0 * PI * 5.0 / sr
}

/// A gain that moves linearly across a block to its new value instead of stepping.
#[derive(Debug, Clone, Copy)]
pub struct Ramp {
    now: f32,
}

impl Ramp {
    pub fn new(v: f32) -> Ramp {
        Ramp { now: v }
    }

    /// Multiplies `io` by a ramp from the last value to `to`.
    pub fn apply(&mut self, to: f32, io: &mut [f32]) {
        let n = io.len().max(1) as f32;
        let step = (to - self.now) / n;
        if step == 0.0 {
            if self.now != 1.0 {
                for s in io.iter_mut() {
                    *s *= to;
                }
            }
        } else {
            let mut g = self.now;
            for s in io.iter_mut() {
                g += step;
                *s *= g;
            }
        }
        self.now = to;
    }

    pub fn value(&self) -> f32 {
        self.now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_have_the_expected_response() {
        let sr = 48_000.0;
        let hp = Coefs::highpass(sr, 700.0, 0.707);
        assert!(hp.magnitude(sr, 70.0) < 0.02);
        assert!((hp.magnitude(sr, 7000.0) - 1.0).abs() < 0.02);
        let pk = Coefs::peaking(sr, 720.0, 0.8, 6.0);
        assert!((gain_to_db(pk.magnitude(sr, 720.0)) - 6.0).abs() < 0.1);
        assert!(gain_to_db(pk.magnitude(sr, 20.0)).abs() < 0.2);
        let ls = Coefs::low_shelf(sr, 120.0, -4.0);
        assert!((gain_to_db(ls.magnitude(sr, 20.0)) + 4.0).abs() < 0.3);
        assert!(gain_to_db(ls.magnitude(sr, 5000.0)).abs() < 0.1);
        let hs = Coefs::high_shelf(sr, 3200.0, 5.0);
        assert!((gain_to_db(hs.magnitude(sr, 15000.0)) - 5.0).abs() < 0.5);
        // The biquad realises the coefficients: a 70 Hz sine through the high-pass mostly vanishes.
        let mut b = Biquad::default();
        let mut peak = 0f32;
        for i in 0..48_000 {
            let y = b.run(&hp, (2.0 * PI * 70.0 * i as f32 / sr).sin());
            if i > 24_000 {
                peak = peak.max(y.abs());
            }
        }
        assert!(peak < 0.02, "{peak}");
    }

    #[test]
    fn dc_blocker_removes_offset() {
        let mut d = DcBlock::default();
        let mut buf = vec![0.5f32; 48_000];
        d.process(dc_coef(48_000.0), &mut buf);
        assert!(buf[47_999].abs() < 1e-3);
    }
}

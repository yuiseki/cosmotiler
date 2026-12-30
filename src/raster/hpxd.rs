//! `hpxd` elevation tiles of EqualTiles (its HPXD.md): the heights of a tile as differences from
//! those of a coarser tile. This writes versions 3 and 4, the ones in use; the arithmetic follows
//! the document to the bit, since a reader has to come to the same predictions.
//!
//! Heights are in metres, row 0 on the south side, NaN where there is none.

use anyhow::{Result, bail};

/// The version of the tiles: how the differences are coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Version {
    /// Varints.
    V3,
    /// A range coder with models by context: smaller, and what the Earth's bundle uses.
    #[default]
    V4,
}

impl Version {
    pub const ALL: [Version; 2] = [Version::V3, Version::V4];
    /// The catalog's `encoding`.
    pub fn as_str(self) -> &'static str {
        match self {
            Version::V3 => "hpxd-v3",
            Version::V4 => "hpxd-v4",
        }
    }
}

/// How the tiles of a bundle are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub version: Version,
    /// Heights are kept in steps of 2^exponent metres (-4 to 6).
    pub exponent: i8,
    /// How many steps a height may be off, besides the rounding to a step.
    pub tolerance: u8,
    /// The orders between a tile and the one it is predicted from (1 to 4), and between the orders
    /// that are kept.
    pub gap: u8,
}

impl Default for Options {
    fn default() -> Self {
        Self { version: Version::V4, exponent: 0, tolerance: 0, gap: 1 }
    }
}

impl Options {
    /// The height step in metres.
    pub fn step_m(&self) -> f64 {
        2f64.powi(self.exponent.into())
    }
    pub fn check(&self, width: u32) -> Result<()> {
        if !(-4..=6).contains(&self.exponent) {
            bail!("hpxd keeps heights in steps of 1/16 to 64 m, in powers of 2");
        }
        if !(1..=4).contains(&self.gap) {
            bail!("hpxd predicts a tile from 1 to 4 orders above, not {}", self.gap);
        }
        if !width.is_power_of_two() || !(16..=32768).contains(&width) {
            bail!("hpxd tiles are a power of 2 wide, from 16 up, not {width}");
        }
        Ok(())
    }
}

/// To the nearest whole number, halves up.
#[inline]
fn round(v: f64) -> f64 {
    let f = v.floor();
    if v - f >= 0.5 { f + 1.0 } else { f }
}

/// The prediction for the sub-square `sub` (base 4, coarse digit first) of a decoded tile `gap`
/// orders above: stretched bilinearly, in whole steps (HPXD.md section 5).
pub fn predict(ancestor: &[f32], sub: u32, gap: u8, width: u32, step_m: f64) -> Vec<f32> {
    let w = width as usize;
    let (mut ox, mut oy) = (0, 0);
    for j in 0..u32::from(gap) {
        let q = (sub >> (2 * (u32::from(gap) - 1 - j))) & 3;
        let half = width >> (j + 1);
        ox += (q & 1) * half;
        oy += (q >> 1) * half;
    }
    let scale = f64::from(1u32 << gap);
    let at = |o: u32, i: usize| {
        let p = (f64::from(o) + (i as f64 + 0.5) / scale - 0.5).clamp(0.0, (w - 1) as f64);
        let p0 = p.floor() as usize;
        (p0, (p0 + 1).min(w - 1), p - p.floor())
    };
    let columns: Vec<_> = (0..w).map(|x| at(ox, x)).collect();
    let mut out = Vec::with_capacity(w * w);
    for y in 0..w {
        let (y0, y1, fy) = at(oy, y);
        for &(x0, x1, fx) in &columns {
            let [a, b, c, d] = [(y0, x0), (y0, x1), (y1, x0), (y1, x1)].map(|(r, c)| f64::from(ancestor[r * w + c]));
            let v = if !(a.is_nan() || b.is_nan() || c.is_nan() || d.is_nan()) {
                let (t, u) = (a + (b - a) * fx, c + (d - c) * fx);
                t + (u - t) * fy
            } else {
                let (mut sum, mut weight) = (0.0, 0.0);
                for (v, k) in [(a, (1.0 - fx) * (1.0 - fy)), (b, fx * (1.0 - fy)), (c, (1.0 - fx) * fy), (d, fx * fy)] {
                    if !v.is_nan() {
                        sum += v * k;
                        weight += k;
                    }
                }
                if weight > 1e-9 { sum / weight } else { f64::NAN }
            };
            out.push((round(v / step_m) * step_m) as f32);
        }
    }
    out
}

/// A tile's payload (before DEFLATE) and its heights as a reader decodes them, from which finer
/// tiles are predicted; none if no pixel has a height.
pub fn encode(heights: &[f32], prediction: Option<&[f32]>, width: u32, o: &Options) -> Result<Option<(Vec<u8>, Vec<f32>)>> {
    let (w, n) = (width as usize, heights.len());
    let valid = heights.iter().filter(|h| !h.is_nan()).count();
    if valid == 0 {
        return Ok(None);
    }
    let unit = o.step_m();
    // Whole steps have to fit the 32-bit floats that readers keep heights in.
    if let Some(h) = heights.iter().find(|h| (f64::from(**h) / unit).abs() > f64::from(1 << 23)) {
        bail!("a height of {h} m is out of range: is it a nodata value the file does not name?");
    }
    let masked = valid < n;
    let version = match o.version {
        Version::V3 => 3,
        Version::V4 => 4,
    };
    let [w0, w1] = (width as u16).to_le_bytes();
    let mut bytes = vec![b'H', b'D', version, masked.into(), o.tolerance, w0, w1, o.exponent as u8, o.gap];
    if masked {
        bytes.extend(heights.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |m, (i, h)| m | (u8::from(!h.is_nan()) << i))));
    }
    let step = 2.0 * f64::from(o.tolerance) + 1.0;
    let mut decoded = vec![f32::NAN; n];
    // Whole steps above the prediction, or above 0 where there is none.
    let base = |i: usize| prediction.map(|p| f64::from(p[i])).filter(|p| !p.is_nan()).map_or(0.0, |p| round(p / unit));
    let zigzag = |q: f64| if q >= 0.0 { q as u32 * 2 } else { (-q) as u32 * 2 - 1 };
    let mut coder = Coder::new(step);
    let mut residuals = vec![f64::NAN; if version == 4 { n } else { 0 }];
    for (i, h) in heights.iter().enumerate().filter(|(_, h)| !h.is_nan()) {
        let b = base(i);
        let r = round(f64::from(*h) / unit) - b;
        let r = if version == 3 {
            let q = round(r / step);
            let mut z = zigzag(q);
            while z >= 128 {
                bytes.push(z as u8 | 128);
                z >>= 7;
            }
            bytes.push(z as u8);
            q * step
        } else {
            let (p, g) = neighbours(&residuals, i % w, i / w, w);
            let q = round((r - p) / step);
            coder.put(&mut bytes, g, zigzag(q));
            residuals[i] = p + q * step;
            residuals[i]
        };
        decoded[i] = ((b + r) * unit) as f32;
    }
    if version == 4 {
        coder.finish(&mut bytes);
    }
    Ok(Some((bytes, decoded)))
}

/// The payload as the archive has it: raw DEFLATE, which readers tell by its not starting with `HD`.
pub fn deflate(payload: &[u8]) -> Result<Vec<u8>> {
    let mut c = libdeflater::Compressor::new(libdeflater::CompressionLvl::new(6).expect("level 6 is valid"));
    let mut out = vec![0; c.deflate_compress_bound(payload.len())];
    let n = c.deflate_compress(payload, &mut out).map_err(|e| anyhow::anyhow!("deflate: {e:?}"))?;
    out.truncate(n);
    Ok(if out.starts_with(b"HD") { payload.to_vec() } else { out })
}

/// The prediction of a residual from those before it in the tile, and how rough they are
/// (HPXD.md section 7.1).
#[inline]
fn neighbours(rr: &[f64], x: usize, y: usize, w: usize) -> (f64, f64) {
    let at = |dx: isize, dy: usize| {
        let c = x as isize + dx;
        if y < dy || c < 0 || c >= w as isize { f64::NAN } else { rr[(y - dy) * w + c as usize] }
    };
    let or = |v: f64, other: f64| if v.is_nan() { other } else { v };
    let up = at(0, 1);
    let a = or(or(at(-1, 0), up), 0.0);
    let b = or(up, a);
    let (c, d) = (or(at(-1, 1), a), or(at(1, 1), b));
    let (aa, bb, bd) = (or(at(-2, 0), a), or(at(0, 2), b), or(at(1, 2), d));
    let dh = (a - aa).abs() + (b - c).abs() + (b - d).abs();
    let dv = (a - c).abs() + (b - bb).abs() + (d - bd).abs();
    let p = if dv - dh > 80.0 {
        a
    } else if dh - dv > 80.0 {
        b
    } else {
        let p = (a + b) / 2.0 + (d - c) / 4.0;
        round(if dv - dh > 32.0 {
            (p + a) / 2.0
        } else if dv - dh > 8.0 {
            (3.0 * p + a) / 4.0
        } else if dh - dv > 32.0 {
            (p + b) / 2.0
        } else if dh - dv > 8.0 {
            (3.0 * p + b) / 4.0
        } else {
            p
        })
    };
    (p, (d - b).abs() + (b - c).abs() + (c - a).abs())
}

const CONTEXTS: usize = 12;
const SYMBOLS: usize = 32;
const ESCAPE: usize = SYMBOLS - 1;
const THRESHOLDS: [f64; 10] = [4.0, 10.0, 18.0, 30.0, 47.0, 70.0, 103.0, 150.0, 216.0, 310.0];

/// The adaptive models and the carry-less range coder (HPXD.md sections 7.2 and 7.3).
struct Coder {
    step: f64,
    freq: [[u32; SYMBOLS]; CONTEXTS],
    total: [u32; CONTEXTS],
    low: u32,
    range: u32,
}

impl Coder {
    fn new(step: f64) -> Self {
        Self { step, freq: [[1; SYMBOLS]; CONTEXTS], total: [SYMBOLS as u32; CONTEXTS], low: 0, range: u32::MAX }
    }

    fn put(&mut self, out: &mut Vec<u8>, roughness: f64, z: u32) {
        let c = if roughness == 0.0 { 0 } else { 1 + THRESHOLDS.iter().take_while(|t| 10.0 * roughness >= self.step * **t).count() };
        let s = (z as usize).min(ESCAPE);
        let cum = self.freq[c][..s].iter().sum();
        self.narrow(out, cum, self.freq[c][s], self.total[c]);
        self.freq[c][s] += 24;
        self.total[c] += 24;
        if self.total[c] > 1 << 16 {
            self.freq[c].iter_mut().for_each(|f| *f = f.div_ceil(2));
            self.total[c] = self.freq[c].iter().sum();
        }
        if s == ESCAPE {
            // Elias gamma, in bits of probability a half.
            let v = z - ESCAPE as u32 + 1;
            let n = v.ilog2();
            for bit in std::iter::repeat_n(0, n as usize).chain((0..=n).rev().map(|i| v >> i & 1)) {
                self.narrow(out, bit, 1, 2);
            }
        }
    }

    #[inline]
    fn narrow(&mut self, out: &mut Vec<u8>, cum: u32, freq: u32, total: u32) {
        self.range /= total;
        self.low = self.low.wrapping_add(cum * self.range);
        self.range *= freq;
        loop {
            if self.low ^ self.low.wrapping_add(self.range) >= 1 << 24 {
                if self.range >= 1 << 16 {
                    break;
                }
                self.range = self.low.wrapping_neg() & 0xffff;
            }
            out.push((self.low >> 24) as u8);
            self.low <<= 8;
            self.range <<= 8;
        }
    }

    fn finish(self, out: &mut Vec<u8>) {
        out.extend(self.low.to_be_bytes());
    }
}

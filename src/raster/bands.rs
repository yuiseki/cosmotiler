//! What the samples of a GeoTIFF mean: palettes, YCbCr, bands stored apart, extra bands and
//! internal masks, turned into what the imagery reader draws.
//!
//! The `tiff` crate decodes the samples of all of these but refuses to name the colour of a palette
//! or a mask, and drops bands beyond the third in a way that breaks horizontal differencing. A
//! [`TiffFile`] shows it such an image as plain bands of brightness, and what the bands are is
//! kept here.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use tiff::ColorType;
use tiff::decoder::{Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

const RGB: u16 = 2;
const PALETTE: u16 = 3;
const MASK: u16 = 4;
const YCBCR: u16 = 6;

/// One image of a TIFF, as its directory describes it.
#[derive(Debug, Clone, Default)]
struct Ifd {
    photometric: u16,
    samples: u16,
    extra: Vec<u16>,
    planar: bool,
    subfile: u32,
    jpeg: bool,
}

impl Ifd {
    /// Whether the `tiff` crate must be shown bands of brightness instead of what they are.
    fn disguised(&self) -> bool {
        match self.photometric {
            PALETTE | MASK => true,
            // Red, green and blue, with an opacity or alone, it reads as they are.
            RGB => self.samples > 4 || (self.samples == 4 && self.extra.first().is_some_and(|&e| !is_alpha(e))),
            _ => false,
        }
    }
}

/// The ExtraSamples values of an opacity: associated and unassociated.
fn is_alpha(extra: u16) -> bool {
    matches!(extra, 1 | 2)
}

/// Bytes to be read at an offset of the file instead of its own.
type Patch = (u64, [u8; 2]);

/// A TIFF file with some of its bytes replaced as they are read.
pub struct TiffFile {
    file: BufReader<File>,
    at: u64,
    patches: Arc<[Patch]>,
}

impl Read for TiffFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.file.read(buf)?;
        for (offset, bytes) in self.patches.iter() {
            for (o, b) in (*offset..).zip(bytes) {
                if let Some(slot) = o.checked_sub(self.at).and_then(|i| buf[..n].get_mut(i as usize)) {
                    *slot = *b;
                }
            }
        }
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for TiffFile {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.at = self.file.seek(pos)?;
        Ok(self.at)
    }
}

/// What reading a file of `len` bytes may take: a header may claim any size at all. No compression
/// of tiles or strips that is in use makes 65,536 bytes of one over a whole file.
pub fn limits(len: u64) -> Limits {
    let mut most = Limits::default();
    let len = usize::try_from(len).unwrap_or(usize::MAX);
    most.decoding_buffer_size = most.decoding_buffer_size.max(len.saturating_mul(1 << 16)).min(isize::MAX as usize);
    most.intermediate_buffer_size = most.intermediate_buffer_size.max(len);
    most.ifd_value_size = most.ifd_value_size.max(len.saturating_mul(8));
    most
}

/// A TIFF whose directories have been read, from which decoders are made.
pub struct Tiff {
    path: PathBuf,
    ifds: Vec<Ifd>,
    patches: Arc<[Patch]>,
}

impl Tiff {
    pub fn open(path: &Path) -> Result<Self> {
        let f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        // A directory that cannot be followed is for the decoder to report.
        let (ifds, patches) = scan(&mut BufReader::new(f)).unwrap_or_default();
        Ok(Self { path: path.to_path_buf(), ifds, patches: patches.into() })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A decoder at the image `ifd`.
    pub fn decoder(&self, ifd: usize) -> Result<Decoder<TiffFile>> {
        let file = File::open(&self.path).with_context(|| format!("opening {}", self.path.display()))?;
        let limits = limits(file.metadata()?.len());
        let file = BufReader::new(file);
        let mut dec = Decoder::new(TiffFile { file, at: 0, patches: Arc::clone(&self.patches) })?.with_limits(limits);
        if ifd > 0 {
            dec.seek_to_image(ifd)?;
        }
        Ok(dec)
    }

    /// What the bands of the image `ifd` are, `dec` being at it.
    pub fn bands<R: Read + Seek>(&self, ifd: usize, dec: &mut Decoder<R>) -> Result<Bands> {
        let Some(i) = self.ifds.get(ifd) else { return Ok(Bands::plain()) };
        let samples = usize::from(i.samples.max(1));
        let meaning = match i.photometric {
            PALETTE => {
                ensure!(samples == 1, "a palette of {samples} bands is not supported");
                Meaning::Palette(palette(&dec.get_tag_u16_vec(Tag::ColorMap)?)?)
            }
            YCBCR => {
                // Others would have their colours at a lower resolution, which only JPEG evens out.
                ensure!(i.jpeg && samples == 3, "YCbCr GeoTIFFs are supported with JPEG compression and three bands only");
                Meaning::YCbCr
            }
            0 | 1 | RGB if i.disguised() || (i.photometric != RGB && samples > 1) => {
                let colours = samples.saturating_sub(i.extra.len());
                let alpha = i.extra.iter().position(|&e| is_alpha(e)).map(|p| colours + p);
                // Bands of no said colour are red, green and blue if there are as many.
                let rgb = i.photometric == RGB || alpha.unwrap_or(samples) >= 3;
                Meaning::Bands { rgb, alpha }
            }
            _ => Meaning::Plain,
        };
        Ok(Bands { samples, planar: i.planar && samples > 1, meaning })
    }

    /// The image that masks the image `ifd` of `width` x `height` pixels.
    pub fn mask_of(&self, ifd: usize, width: usize, height: usize) -> Result<Option<usize>> {
        for (n, i) in self.ifds.iter().enumerate() {
            if n != ifd && i.subfile & 4 != 0 && i.photometric == MASK && i.samples <= 1 {
                let (w, h) = self.decoder(n)?.dimensions()?;
                if (w as usize, h as usize) == (width, height) {
                    return Ok(Some(n));
                }
            }
        }
        Ok(None)
    }
}

/// The directories of a TIFF or BigTIFF in their order, and the bytes to change.
fn scan(f: &mut (impl Read + Seek)) -> Result<(Vec<Ifd>, Vec<Patch>)> {
    let mut head = [0u8; 16];
    f.read_exact(&mut head[..8])?;
    let le = match &head[..2] {
        b"II" => true,
        b"MM" => false,
        _ => bail!("not a TIFF"),
    };
    let uint = |b: &[u8]| -> u64 {
        let join = |v: u64, &b: &u8| v << 8 | u64::from(b);
        if le { b.iter().rev().fold(0, join) } else { b.iter().fold(0, join) }
    };
    let big = match uint(&head[2..4]) {
        42 => false,
        43 => true,
        _ => bail!("not a TIFF"),
    };
    let mut next = if big {
        f.read_exact(&mut head[8..])?;
        uint(&head[8..16])
    } else {
        uint(&head[4..8])
    };
    // Sizes of the number of entries, of an entry and of an offset.
    let (count_len, entry_len, offset_len) = if big { (8, 20, 8) } else { (2, 12, 4) };
    let (mut ifds, mut patches, mut seen) = (vec![], vec![], std::collections::HashSet::new());
    while next != 0 && seen.insert(next) {
        f.seek(SeekFrom::Start(next))?;
        let mut b = [0u8; 8];
        f.read_exact(&mut b[..count_len])?;
        let n = uint(&b[..count_len]) as usize;
        ensure!(n <= 65_535, "a directory of {n} entries");
        let mut dir = vec![0u8; n * entry_len + offset_len];
        f.read_exact(&mut dir)?;
        let mut ifd = Ifd { samples: 1, ..Ifd::default() };
        let mut photometric_at = None;
        for (k, e) in dir[..n * entry_len].chunks_exact(entry_len).enumerate() {
            let count = uint(&e[4..4 + offset_len]) as usize;
            let value = &e[4 + offset_len..];
            let short = uint(&value[..2]) as u16;
            match uint(&e[..2]) {
                254 => ifd.subfile = uint(&value[..4]) as u32,
                259 => ifd.jpeg = short == 7,
                262 => {
                    ifd.photometric = short;
                    photometric_at = Some(next + (count_len + k * entry_len + 4 + offset_len) as u64);
                }
                277 => ifd.samples = short,
                284 => ifd.planar = short == 2,
                338 if count * 2 <= offset_len => ifd.extra = value.chunks_exact(2).take(count).map(|v| uint(v) as u16).collect(),
                338 => {
                    ensure!(count <= 65_535, "{count} extra samples");
                    let mut v = vec![0u8; count * 2];
                    f.seek(SeekFrom::Start(uint(value)))?;
                    f.read_exact(&mut v)?;
                    ifd.extra = v.chunks_exact(2).map(|v| uint(v) as u16).collect();
                }
                _ => {}
            }
        }
        if let Some(at) = photometric_at.filter(|_| ifd.disguised()) {
            patches.push((at, if le { [1, 0] } else { [0, 1] }));
        }
        ifds.push(ifd);
        next = uint(&dir[n * entry_len..]);
    }
    Ok((ifds, patches))
}

/// The colours of a ColorMap: all the reds, then the greens, then the blues, of 16 bits.
fn palette(map: &[u16]) -> Result<Vec<[u8; 3]>> {
    let n = map.len() / 3;
    ensure!(n > 0 && map.len().is_multiple_of(3), "a palette of {} values", map.len());
    // Some writers put 8 bits there.
    let shift = if map.iter().all(|&v| v < 256) { 0 } else { 8 };
    let c = |i: usize| (map[i] >> shift) as u8;
    Ok((0..n).map(|i| [c(i), c(n + i), c(2 * n + i)]).collect())
}

/// The bands of an image and what they are.
#[derive(Debug, Clone)]
pub struct Bands {
    samples: usize,
    /// Each band has chunks of its own.
    planar: bool,
    meaning: Meaning,
}

#[derive(Debug, Clone)]
enum Meaning {
    /// As the decoder names them.
    Plain,
    Palette(Vec<[u8; 3]>),
    YCbCr,
    /// The first band is a brightness, or the first three are red, green and blue; the opacity is
    /// the band `alpha`.
    Bands {
        rgb: bool,
        alpha: Option<usize>,
    },
}

impl Bands {
    fn plain() -> Self {
        Self { samples: 1, planar: false, meaning: Meaning::Plain }
    }

    /// Whether the samples are as the decoder names them, in one piece.
    pub fn is_plain(&self) -> bool {
        !self.planar && matches!(self.meaning, Meaning::Plain)
    }

    /// How many times the chunks of one band there are.
    pub fn planes(&self) -> usize {
        if self.planar { self.samples } else { 1 }
    }

    /// The samples of a chunk of `n` pixels, all bands of a pixel together. `per_plane` is the
    /// number of chunks of a band.
    pub fn read_chunk<R: Read + Seek>(&self, dec: &mut Decoder<R>, chunk: u32, per_plane: u32, n: usize) -> Result<DecodingResult> {
        if !self.planar {
            return Ok(dec.read_chunk(chunk)?);
        }
        let planes = (0..self.samples as u32).map(|p| dec.read_chunk(chunk + p * per_plane)).collect::<Result<Vec<_>, _>>()?;
        macro_rules! together {
            ($($kind:ident),*) => {
                match &planes[0] {
                    $(DecodingResult::$kind(_) => {
                        let planes = planes.iter().map(|p| match p {
                            // The last row of chunks may come with its padding.
                            DecodingResult::$kind(v) if v.len() >= n => Ok(&v[..n]),
                            _ => bail!("bands of different sizes"),
                        }).collect::<Result<Vec<_>>>()?;
                        DecodingResult::$kind((0..n).flat_map(|i| planes.iter().map(move |p| p[i])).collect())
                    })*
                    _ => bail!("unsupported samples in separate bands"),
                }
            };
        }
        Ok(together!(U8, U16, F32))
    }

    /// Samples as gray, RGB or RGBA, for pixels in rows of `width`.
    pub fn to_colour(&self, color: ColorType, img: DecodingResult, width: usize, n: usize, nodata: Option<f32>) -> Result<(ColorType, DecodingResult)> {
        match (&self.meaning, img) {
            (Meaning::Plain, img) => Ok((color, img)),
            (Meaning::YCbCr, DecodingResult::U8(mut v)) => {
                v.chunks_exact_mut(3).for_each(|p| p.copy_from_slice(&ycbcr_to_rgb([p[0], p[1], p[2]])));
                Ok((ColorType::RGB(8), DecodingResult::U8(v)))
            }
            (Meaning::Palette(colours), img) => {
                let indices = match img {
                    DecodingResult::U8(v) if color.bit_depth() < 8 => unpack(&v, color.bit_depth(), width, n)?,
                    DecodingResult::U8(v) => v.into_iter().map(u16::from).collect(),
                    DecodingResult::U16(v) => v,
                    _ => bail!("unsupported palette indices"),
                };
                let rgba = indices.iter().flat_map(|&i| match colours.get(usize::from(i)) {
                    Some(&[r, g, b]) if nodata != Some(f32::from(i)) => [r, g, b, 255],
                    _ => [0; 4],
                });
                Ok((ColorType::RGBA(8), DecodingResult::U8(rgba.collect())))
            }
            (&Meaning::Bands { rgb, alpha }, img) => {
                let s = self.samples;
                let colours = if rgb { [0, 1, 2] } else { [0, 0, 0] };
                ensure!(alpha.is_none_or(|a| a < s) && (!rgb || s >= 3), "{s} bands are fewer than the file says");
                macro_rules! pick {
                    ($($kind:ident),*) => {
                        match img {
                            $(DecodingResult::$kind(v) => {
                                ensure!(v.len() == n * s, "{} samples for {n} pixels of {s} bands", v.len());
                                DecodingResult::$kind(v.chunks_exact(s).flat_map(|p| colours.into_iter().chain(alpha).map(|b| p[b])).collect())
                            })*
                            _ => bail!("unsupported samples in {s} bands"),
                        }
                    };
                }
                let bits = color.bit_depth();
                Ok((if alpha.is_some() { ColorType::RGBA(bits) } else { ColorType::RGB(bits) }, pick!(U8, U16, F32)))
            }
            _ => bail!("unsupported imagery GeoTIFF samples"),
        }
    }
}

/// Numbers of fewer than 8 bits, packed from the high bits of each byte in rows of whole bytes.
fn unpack(v: &[u8], bits: u8, width: usize, n: usize) -> Result<Vec<u16>> {
    let bits = usize::from(bits);
    ensure!(matches!(bits, 1 | 2 | 4) && width > 0, "indices of {bits} bits are not supported");
    let stride = (width * bits).div_ceil(8);
    ensure!(v.len() >= n / width * stride, "{} bytes for {n} indices of {bits} bits", v.len());
    let at = |i: usize| {
        let bit = i % width * bits;
        u16::from(v[i / width * stride + bit / 8] >> (8 - bits - bit % 8) & ((1 << bits) - 1))
    };
    Ok((0..n).map(at).collect())
}

/// BT.601 at full range, as JPEG has it.
fn ycbcr_to_rgb([y, cb, cr]: [u8; 3]) -> [u8; 3] {
    let (y, cb, cr) = (f32::from(y), f32::from(cb) - 128.0, f32::from(cr) - 128.0);
    [y + 1.402 * cr, y - 0.344_136 * cb - 0.714_136 * cr, y + 1.772 * cb].map(|v| v.round().clamp(0.0, 255.0) as u8)
}

/// Whether each pixel of the box `x`, `y`, `w`, `h` is to be drawn, from the mask `dec` is at. Its
/// chunks need not be those of the image.
pub fn read_mask<R: Read + Seek>(dec: &mut Decoder<R>, x: usize, y: usize, w: usize, h: usize) -> Result<Vec<bool>> {
    let bits = dec.colortype()?.bit_depth();
    let (width, _) = dec.dimensions()?;
    let (cw, ch) = dec.chunk_dimensions();
    let (cw, ch) = (cw.max(1) as usize, ch.max(1) as usize);
    let across = (width as usize).div_ceil(cw);
    let mut out = vec![false; w * h];
    for cy in y / ch..(y + h).div_ceil(ch) {
        for cx in x / cw..(x + w).div_ceil(cw) {
            let chunk = (cy * across + cx) as u32;
            let (dw, dh) = dec.chunk_data_dimensions(chunk);
            let (dw, dh) = (dw as usize, dh as usize);
            let DecodingResult::U8(v) = dec.read_chunk(chunk)? else { bail!("unsupported mask samples") };
            let v = if bits < 8 { unpack(&v, bits, dw, dw * dh)? } else { v.into_iter().map(u16::from).collect() };
            for row in y.max(cy * ch)..(y + h).min(cy * ch + dh) {
                for col in x.max(cx * cw)..(x + w).min(cx * cw + dw) {
                    out[(row - y) * w + col - x] = v[(row - cy * ch) * dw + col - cx * cw] != 0;
                }
            }
        }
    }
    Ok(out)
}

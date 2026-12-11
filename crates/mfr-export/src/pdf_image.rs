//! Letterhead seal → PDF `/Image` XObject samples.
//!
//! JPEG seals are embedded verbatim (`/DCTDecode`, zero re-encoding). PNG seals are decoded with
//! the minimal `png` decoder, split into an 8-bit gray/RGB color stream plus an optional 8-bit
//! alpha `/SMask`, and zlib-compressed (`/FlateDecode`).

use std::io::Cursor;

use mfr_core::{SealFormat, SealImage};
use miniz_oxide::deflate::compress_to_vec_zlib;
use png::{BitDepth, ColorType, Transformations};

/// Largest side (pixels) embedded in the PDF; the seal prints at 1", so this is >1000 dpi.
const MAX_SIDE_PX: u32 = 1024;

pub(crate) enum Samples {
    /// Raw JPEG file bytes (`/DCTDecode`).
    Jpeg(Vec<u8>),
    /// zlib-compressed 8-bit samples (`/FlateDecode`).
    Flate(Vec<u8>),
}

/// Image data ready to be written as one (or two, with alpha) PDF image XObjects.
pub(crate) struct PdfImage {
    pub width: u32,
    pub height: u32,
    /// Original pixel size, used for aspect-correct placement inside the seal rect.
    pub aspect: (u32, u32),
    pub gray: bool,
    pub color: Samples,
    /// zlib-compressed 8-bit alpha plane (`/SMask`), present only if some pixel is not opaque.
    pub alpha: Option<Vec<u8>>,
}

impl PdfImage {
    /// Prepares the seal for `custom_seal_path`, falling back to the packaged DAF seal if the
    /// custom file is missing/unreadable/undecodable.
    pub(crate) fn for_letterhead(custom_seal_path: Option<&str>) -> Self {
        Self::prepare(&SealImage::resolve(custom_seal_path))
            .or_else(|| Self::prepare(&SealImage::default_daf()))
            .expect("packaged DAF seal must decode")
    }

    /// Prepares the right-hand unit seal; `None` if unset, unreadable, or undecodable.
    pub(crate) fn for_unit_seal(unit_seal_path: Option<&str>) -> Option<Self> {
        let path = unit_seal_path.map(str::trim).filter(|p| !p.is_empty())?;
        Self::prepare(&SealImage::load_file(std::path::Path::new(path))?)
    }

    pub(crate) fn prepare(seal: &SealImage) -> Option<Self> {
        match seal.format {
            SealFormat::Jpeg => Some(Self {
                width: seal.width,
                height: seal.height,
                aspect: (seal.width, seal.height),
                gray: seal.components == 1,
                color: Samples::Jpeg(seal.bytes.clone()),
                alpha: None,
            }),
            SealFormat::Png => Self::prepare_png(seal),
        }
    }

    fn prepare_png(seal: &SealImage) -> Option<Self> {
        let mut decoder = png::Decoder::new(Cursor::new(&seal.bytes));
        decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0u8; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        if info.bit_depth != BitDepth::Eight {
            return None;
        }
        let channels = match info.color_type {
            ColorType::Grayscale => 1,
            ColorType::GrayscaleAlpha => 2,
            ColorType::Rgb => 3,
            ColorType::Rgba => 4,
            ColorType::Indexed => return None, // EXPAND always resolves palettes
        };
        let (mut w, mut h) = (info.width as usize, info.height as usize);
        let mut px = buf[..info.buffer_size()].to_vec();
        let factor = (w.max(h)).div_ceil(MAX_SIDE_PX as usize);
        if factor > 1 {
            (px, w, h) = box_downscale(&px, w, h, channels, factor);
        }

        let has_alpha = channels == 2 || channels == 4;
        let color_channels = channels - usize::from(has_alpha);
        let mut color = Vec::with_capacity(w * h * color_channels);
        let mut alpha = Vec::with_capacity(if has_alpha { w * h } else { 0 });
        for p in px.chunks_exact(channels) {
            color.extend_from_slice(&p[..color_channels]);
            if has_alpha {
                alpha.push(p[color_channels]);
            }
        }
        let alpha = (has_alpha && alpha.iter().any(|&a| a != 255))
            .then(|| compress_to_vec_zlib(&alpha, 6));

        Some(Self {
            width: w as u32,
            height: h as u32,
            aspect: (seal.width, seal.height),
            gray: color_channels == 1,
            color: Samples::Flate(compress_to_vec_zlib(&color, 6)),
            alpha,
        })
    }

    /// Aspect-preserving placement `(dx, dy, w, h)` (pt) inside a `w × h` box.
    pub(crate) fn fit_within(&self, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let (iw, ih) = (self.aspect.0 as f32, self.aspect.1 as f32);
        let scale = (w / iw).min(h / ih);
        let (fw, fh) = (iw * scale, ih * scale);
        ((w - fw) * 0.5, (h - fh) * 0.5, fw, fh)
    }
}

/// Averages `factor × factor` pixel blocks (all channels, including alpha).
fn box_downscale(px: &[u8], w: usize, h: usize, ch: usize, factor: usize) -> (Vec<u8>, usize, usize) {
    let (nw, nh) = (w / factor, h / factor);
    let mut out = Vec::with_capacity(nw * nh * ch);
    for y in 0..nh {
        for x in 0..nw {
            for c in 0..ch {
                let mut sum = 0usize;
                for dy in 0..factor {
                    for dx in 0..factor {
                        sum += px[((y * factor + dy) * w + x * factor + dx) * ch + c] as usize;
                    }
                }
                out.push((sum / (factor * factor)) as u8);
            }
        }
    }
    (out, nw.max(1), nh.max(1))
}

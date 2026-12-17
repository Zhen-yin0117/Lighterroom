//! Turn an opened file into a display JPEG: pick a candidate, decode with
//! DCT scaling (1/2, 1/4, 1/8 when the target is small), resize to fit,
//! rotate upright, re-encode. The browser then decodes a small JPEG.

use super::{open, Format, Opened, PreviewError, Source};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "edge")]
pub enum Variant {
    /// Filmstrip thumbnail.
    Thumb,
    /// Fit inside a square of this many device pixels.
    Fit(u32),
    /// 100% view: the largest preview, full size.
    Full,
}

impl Variant {
    fn long_edge(&self) -> Option<u32> {
        match self {
            Variant::Thumb => Some(320),
            Variant::Fit(e) => Some(*e),
            Variant::Full => None,
        }
    }

    fn quality(&self) -> u8 {
        match self {
            Variant::Thumb => 80,
            Variant::Fit(_) => 88,
            Variant::Full => 92,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Rendered {
    #[serde(skip)]
    pub jpeg: Vec<u8>,
    /// Upright size of `jpeg`.
    pub width: u32,
    pub height: u32,
    pub format: Format,
    /// Upright size of the largest embedded preview.
    pub preview_width: u32,
    pub preview_height: u32,
    pub low_res: bool,
    pub source: &'static str,
}

#[derive(Debug)]
pub struct Rgb {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

fn decode_jpeg(data: &[u8], target: Option<u32>) -> Result<Rgb, PreviewError> {
    let mut dec = jpeg_decoder::Decoder::new(data);
    dec.read_info().map_err(|_| PreviewError::Corrupt)?;
    let info = dec.info().ok_or(PreviewError::Corrupt)?;
    let (w0, h0) = (info.width as u32, info.height as u32);
    if let Some(t) = target {
        let long = w0.max(h0);
        // Accept an IDCT scale down to 80% of the target: decoding a 4416 px
        // preview at 1/2 (2208 px) for a 2560 px screen is twice as fast as
        // a full decode plus resize, and the browser scales the rest.
        let t = t * 4 / 5;
        if long > t {
            // Ask for the fitted size; the decoder picks the smallest IDCT
            // scale that is still at least that big.
            let rw = ((w0 as u64 * t as u64) / long as u64).max(1) as u16;
            let rh = ((h0 as u64 * t as u64) / long as u64).max(1) as u16;
            dec.scale(rw, rh).map_err(|_| PreviewError::Corrupt)?;
        }
    }
    let px = dec.decode().map_err(|_| PreviewError::Corrupt)?;
    let info = dec.info().ok_or(PreviewError::Corrupt)?;
    let (w, h) = (info.width as u32, info.height as u32);
    let px = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => px,
        jpeg_decoder::PixelFormat::L8 => px.iter().flat_map(|&v| [v, v, v]).collect(),
        jpeg_decoder::PixelFormat::L16 => px.as_chunks::<2>().0.iter().flat_map(|c| [c[0], c[0], c[0]]).collect(),
        jpeg_decoder::PixelFormat::CMYK32 => px
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|c| {
                let k = 255 - c[3] as u16;
                let f = |v: u8| ((255 - v as u16) * k / 255) as u8;
                [f(c[0]), f(c[1]), f(c[2])]
            })
            .collect(),
    };
    if px.len() != (w * h * 3) as usize {
        return Err(PreviewError::Corrupt);
    }
    Ok(Rgb { w, h, px })
}

fn decode_image(data: &[u8]) -> Result<Rgb, PreviewError> {
    let img = image::load_from_memory(data).map_err(|_| PreviewError::Corrupt)?.to_rgb8();
    Ok(Rgb { w: img.width(), h: img.height(), px: img.into_raw() })
}

fn fit(img: Rgb, target: Option<u32>) -> Result<Rgb, PreviewError> {
    let Some(t) = target else { return Ok(img) };
    let long = img.w.max(img.h);
    if long <= t {
        return Ok(img);
    }
    let nw = ((img.w as u64 * t as u64) / long as u64).max(1) as u32;
    let nh = ((img.h as u64 * t as u64) / long as u64).max(1) as u32;
    use fast_image_resize as fr;
    let src = fr::images::Image::from_vec_u8(img.w, img.h, img.px, fr::PixelType::U8x3).map_err(|_| PreviewError::Corrupt)?;
    let mut dst = fr::images::Image::new(nw, nh, fr::PixelType::U8x3);
    let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Bilinear));
    fr::Resizer::new().resize(&src, &mut dst, &opts).map_err(|_| PreviewError::Corrupt)?;
    Ok(Rgb { w: nw, h: nh, px: dst.into_vec() })
}

/// Apply EXIF orientation 1–8 so the pixels are upright.
pub(crate) fn orient(img: Rgb, o: u8) -> Rgb {
    if !(2..=8).contains(&o) {
        return img;
    }
    let (w, h) = (img.w as usize, img.h as usize);
    let swap = o >= 5;
    let (nw, nh) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![0u8; img.px.len()];
    for y in 0..nh {
        for x in 0..nw {
            // source coordinate for output (x, y)
            let (sx, sy) = match o {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                8 => (w - 1 - y, x),
                _ => unreachable!(),
            };
            let s = (sy * w + sx) * 3;
            let d = (y * nw + x) * 3;
            out[d..d + 3].copy_from_slice(&img.px[s..s + 3]);
        }
    }
    Rgb { w: nw as u32, h: nh as u32, px: out }
}

fn encode(img: &Rgb, quality: u8) -> Result<Vec<u8>, PreviewError> {
    let mut out = Vec::with_capacity(img.px.len() / 8);
    let (w, h) = (u16::try_from(img.w).map_err(|_| PreviewError::Corrupt)?, u16::try_from(img.h).map_err(|_| PreviewError::Corrupt)?);
    jpeg_encoder::Encoder::new(&mut out, quality)
        .encode(&img.px, w, h, jpeg_encoder::ColorType::Rgb)
        .map_err(|_| PreviewError::Corrupt)?;
    Ok(out)
}

pub fn render_opened(o: &Opened, variant: Variant) -> Result<Rendered, PreviewError> {
    let target = variant.long_edge();
    let swap = o.orientation >= 5;
    let (img, source, pw, ph) = match &o.source {
        Source::Jpegs(_) => {
            let c = match variant {
                Variant::Full => o.largest(),
                _ => o.for_target(target.unwrap_or(0)),
            }
            .ok_or(PreviewError::NoneEmbedded)?;
            let largest = o.largest().and_then(|c| c.sof).ok_or(PreviewError::NoneEmbedded)?;
            (decode_jpeg(o.bytes(c), target)?, c.source, largest.width, largest.height)
        }
        Source::Image => {
            let img = decode_image(&o.map)?;
            let (w, h) = (img.w, img.h);
            (img, "file", w, h)
        }
    };
    let img = orient(fit(img, target)?, o.orientation);
    let (preview_width, preview_height) = if swap { (ph, pw) } else { (pw, ph) };
    Ok(Rendered {
        jpeg: encode(&img, variant.quality())?,
        width: img.w,
        height: img.h,
        format: o.format,
        preview_width,
        preview_height,
        low_res: o.low_res(),
        source,
    })
}

pub fn render(path: &Path, variant: Variant) -> Result<Rendered, PreviewError> {
    let opened = open(path)?;
    render_opened(&opened, variant)
}

#[cfg(test)]
mod tests {
    use super::super::jpeg::testutil::jpeg;
    use super::*;

    fn write(bytes: &[u8]) -> tempfile::NamedTempFile {
        let f = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(f.path(), bytes).unwrap();
        f
    }

    #[test]
    fn fit_rotates_and_reports_low_res() {
        let f = write(&jpeg(1200, 800, Some(6)));
        let r = render(f.path(), Variant::Fit(600)).unwrap();
        assert_eq!((r.width, r.height), (400, 600), "rotated 90° and fitted");
        assert_eq!((r.preview_width, r.preview_height), (800, 1200));
        assert!(r.low_res);
        assert_eq!(&r.jpeg[0..2], &[0xFF, 0xD8]);
        let full = render(f.path(), Variant::Full).unwrap();
        assert_eq!((full.width, full.height), (800, 1200));
    }

    #[test]
    fn orientation_maps_pixels_correctly() {
        // 2x1 image: red | blue
        let img = || Rgb { w: 2, h: 1, px: vec![255, 0, 0, 0, 0, 255] };
        let r = orient(img(), 6); // 90° CW: red on top
        assert_eq!((r.w, r.h), (1, 2));
        assert_eq!(&r.px[0..3], &[255, 0, 0]);
        let r = orient(img(), 8); // 90° CCW: blue on top
        assert_eq!(&r.px[0..3], &[0, 0, 255]);
        let r = orient(img(), 3);
        assert_eq!(&r.px[0..3], &[0, 0, 255]);
    }

    #[test]
    fn errors_are_codes_not_panics() {
        let f = write(b"definitely not an image, just some text bytes");
        assert_eq!(render(f.path(), Variant::Thumb).unwrap_err(), PreviewError::UnsupportedCodec);
        let mut broken = jpeg(64, 64, None);
        broken.truncate(200);
        let f = write(&broken);
        assert!(render(f.path(), Variant::Thumb).is_err());
        assert_eq!(render(Path::new("/no/such/file.ARW"), Variant::Thumb).unwrap_err(), PreviewError::Io);
    }
}

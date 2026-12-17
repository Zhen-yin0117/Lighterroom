//! Pixel work for the export pipeline, all in memory (RFC §4.1): decode the
//! master, resize, crop or pad to a ratio, and encode a JPEG that is
//! strictly smaller than a size limit.

pub use crate::raw_preview::render::Rgb;
use crate::raw_preview::{jpeg as jpeg_markers, render::orient};

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ImageError {
    #[error("master could not be decoded")]
    Decode,
    #[error("image too large to encode as JPEG")]
    TooLarge,
    #[error("could not get under the size limit")]
    SizeLimit,
    #[error("encoder failed")]
    Encode,
}

/// Segments of the master worth carrying over.
#[derive(Debug, Default, Clone)]
pub struct Carry {
    /// ICC profile, reassembled from APP2 chunks.
    pub icc: Option<Vec<u8>>,
    /// Whole APP1 Exif payload, including the `Exif\0\0` header.
    pub exif: Option<Vec<u8>>,
}

/// Walk the JPEG header segments up to SOS.
fn segments(data: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return out;
    }
    let mut i = 2;
    while i + 4 <= data.len() {
        if data[i] != 0xFF {
            break;
        }
        let marker = data[i + 1];
        if marker == 0xFF {
            i += 1;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
        if len < 2 || i + 2 + len > data.len() {
            break;
        }
        out.push((marker, &data[i + 4..i + 2 + len]));
        i += 2 + len;
    }
    out
}

pub fn carry(data: &[u8]) -> Carry {
    let mut icc_chunks: Vec<(u8, &[u8])> = Vec::new();
    let mut exif = None;
    for (marker, body) in segments(data) {
        if marker == 0xE2 && body.len() > 14 && &body[..12] == b"ICC_PROFILE\0" {
            icc_chunks.push((body[12], &body[14..]));
        } else if marker == 0xE1 && exif.is_none() && body.starts_with(b"Exif\0\0") {
            exif = Some(body.to_vec());
        }
    }
    icc_chunks.sort_by_key(|c| c.0);
    let icc = (!icc_chunks.is_empty()).then(|| icc_chunks.iter().flat_map(|c| c.1.iter().copied()).collect());
    Carry { icc, exif }
}

/// Decode a master (JPEG, TIFF or PNG) to upright 8-bit RGB.
pub fn decode_master(data: &[u8]) -> Result<(Rgb, Carry), ImageError> {
    if data.starts_with(&[0xFF, 0xD8]) {
        let mut dec = jpeg_decoder::Decoder::new(data);
        let px = dec.decode().map_err(|_| ImageError::Decode)?;
        let info = dec.info().ok_or(ImageError::Decode)?;
        let (w, h) = (info.width as u32, info.height as u32);
        let px = match info.pixel_format {
            jpeg_decoder::PixelFormat::RGB24 => px,
            jpeg_decoder::PixelFormat::L8 => px.iter().flat_map(|&v| [v, v, v]).collect(),
            jpeg_decoder::PixelFormat::L16 => px.as_chunks::<2>().0.iter().flat_map(|c| [c[0], c[0], c[0]]).collect(),
            jpeg_decoder::PixelFormat::CMYK32 => return Err(ImageError::Decode),
        };
        if px.len() != (w * h * 3) as usize {
            return Err(ImageError::Decode);
        }
        let o = jpeg_markers::exif_orientation(data).unwrap_or(1);
        let mut c = carry(data);
        if o != 1 {
            // Pixels are made upright here, so a copied EXIF would rotate twice.
            c.exif = None;
        }
        return Ok((orient(Rgb { w, h, px }, o), c));
    }
    let img = image::load_from_memory(data).map_err(|_| ImageError::Decode)?;
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    Ok((Rgb { w, h, px: rgb.into_raw() }, Carry::default()))
}

pub fn resize(img: &Rgb, w: u32, h: u32) -> Rgb {
    if (w, h) == (img.w, img.h) {
        return Rgb { w, h, px: img.px.clone() };
    }
    use fast_image_resize as fr;
    let src = fr::images::ImageRef::new(img.w, img.h, &img.px, fr::PixelType::U8x3).expect("valid rgb buffer");
    let mut dst = fr::images::Image::new(w.max(1), h.max(1), fr::PixelType::U8x3);
    let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::Lanczos3));
    fr::Resizer::new().resize(&src, &mut dst, &opts).expect("same pixel type");
    Rgb { w: w.max(1), h: h.max(1), px: dst.into_vec() }
}

/// Scale so the long edge is at most `long`; never upscales.
pub fn scale_to_fit(w: u32, h: u32, long: u32) -> (u32, u32) {
    let l = w.max(h);
    if l <= long {
        return (w, h);
    }
    let f = long as f64 / l as f64;
    (((w as f64 * f).round() as u32).max(1), ((h as f64 * f).round() as u32).max(1))
}

/// The largest `aw:ah` box that fits inside `w×h` (for cropping).
pub fn inner_box(w: u32, h: u32, [aw, ah]: [u32; 2]) -> (u32, u32) {
    if w as u64 * ah as u64 > h as u64 * aw as u64 {
        (((h as u64 * aw as u64) / ah as u64) as u32, h)
    } else {
        (w, ((w as u64 * ah as u64) / aw as u64) as u32)
    }
}

/// The smallest `aw:ah` box that holds `w×h` (for padding).
pub fn outer_box(w: u32, h: u32, [aw, ah]: [u32; 2]) -> (u32, u32) {
    if w as u64 * ah as u64 > h as u64 * aw as u64 {
        (w, (w as u64 * ah as u64).div_ceil(aw as u64) as u32)
    } else {
        ((h as u64 * aw as u64).div_ceil(ah as u64) as u32, h)
    }
}

pub fn crop_center(img: &Rgb, cw: u32, ch: u32) -> Rgb {
    let (cw, ch) = (cw.min(img.w), ch.min(img.h));
    let x0 = (img.w - cw) / 2;
    let y0 = (img.h - ch) / 2;
    let mut px = Vec::with_capacity((cw * ch * 3) as usize);
    for y in y0..y0 + ch {
        let s = ((y * img.w + x0) * 3) as usize;
        px.extend_from_slice(&img.px[s..s + (cw * 3) as usize]);
    }
    Rgb { w: cw, h: ch, px }
}

pub fn solid(w: u32, h: u32, rgb: [u8; 3]) -> Rgb {
    let mut px = Vec::with_capacity((w * h * 3) as usize);
    for _ in 0..(w * h) {
        px.extend_from_slice(&rgb);
    }
    Rgb { w, h, px }
}

/// A soft, darkened background from the picture itself: shrink to a few
/// dozen pixels (that is the blur), cover-scale back up, dim.
pub fn blurred_background(img: &Rgb, w: u32, h: u32) -> Rgb {
    let (sw, sh) = scale_to_fit(img.w, img.h, 24);
    let tiny = resize(img, sw, sh);
    // cover: crop the tiny image to the canvas ratio first
    let (cw, ch) = inner_box(tiny.w, tiny.h, [w, h]);
    let tiny = crop_center(&tiny, cw.max(1), ch.max(1));
    use fast_image_resize as fr;
    let src = fr::images::ImageRef::new(tiny.w, tiny.h, &tiny.px, fr::PixelType::U8x3).expect("valid rgb buffer");
    let mut dst = fr::images::Image::new(w, h, fr::PixelType::U8x3);
    let opts = fr::ResizeOptions::new().resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::CatmullRom));
    fr::Resizer::new().resize(&src, &mut dst, &opts).expect("same pixel type");
    let mut px = dst.into_vec();
    for v in px.iter_mut() {
        *v = ((*v as u16 * 165) / 255) as u8;
    }
    Rgb { w, h, px }
}

/// Copy `src` onto `dst` with its top-left corner at (x, y).
pub fn paste(dst: &mut Rgb, src: &Rgb, x: u32, y: u32) {
    let w = src.w.min(dst.w.saturating_sub(x));
    for row in 0..src.h.min(dst.h.saturating_sub(y)) {
        let s = (row * src.w * 3) as usize;
        let d = (((y + row) * dst.w + x) * 3) as usize;
        dst.px[d..d + (w * 3) as usize].copy_from_slice(&src.px[s..s + (w * 3) as usize]);
    }
}

pub fn encode(img: &Rgb, quality: u8, carry: &Carry, keep_exif: bool) -> Result<Vec<u8>, ImageError> {
    let w = u16::try_from(img.w).map_err(|_| ImageError::TooLarge)?;
    let h = u16::try_from(img.h).map_err(|_| ImageError::TooLarge)?;
    let mut out = Vec::with_capacity(img.px.len() / 6);
    let mut enc = jpeg_encoder::Encoder::new(&mut out, quality);
    if keep_exif {
        if let Some(exif) = &carry.exif {
            enc.add_app_segment(1, exif.clone()).map_err(|_| ImageError::Encode)?;
        }
    }
    if let Some(icc) = &carry.icc {
        enc.add_icc_profile(icc).map_err(|_| ImageError::Encode)?;
    }
    enc.encode(&img.px, w, h, jpeg_encoder::ColorType::Rgb).map_err(|_| ImageError::Encode)?;
    Ok(out)
}

/// The result of a size-limited encode.
#[derive(Debug)]
pub struct Encoded {
    pub bytes: Vec<u8>,
    pub quality: u8,
    pub width: u32,
    pub height: u32,
}

const MIN_QUALITY: u8 = 40;

/// Encode at the highest quality (≤ `quality`) whose file is strictly
/// smaller than `max_bytes`, by binary search. When even the minimum
/// quality is too big, shrink the picture by 15% and search again.
pub fn encode_capped(img: Rgb, quality: u8, max_bytes: Option<u64>, carry: &Carry, keep_exif: bool) -> Result<Encoded, ImageError> {
    let Some(max) = max_bytes else {
        let bytes = encode(&img, quality, carry, keep_exif)?;
        return Ok(Encoded { bytes, quality, width: img.w, height: img.h });
    };
    let mut img = img;
    for _ in 0..8 {
        let first = encode(&img, quality, carry, keep_exif)?;
        if (first.len() as u64) < max {
            return Ok(Encoded { bytes: first, quality, width: img.w, height: img.h });
        }
        let (mut lo, mut hi) = (MIN_QUALITY, quality.saturating_sub(1));
        let mut best: Option<(u8, Vec<u8>)> = None;
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let b = encode(&img, mid, carry, keep_exif)?;
            if (b.len() as u64) < max {
                best = Some((mid, b));
                lo = mid + 1;
            } else {
                if mid == 0 {
                    break;
                }
                hi = mid - 1;
            }
        }
        if let Some((q, bytes)) = best {
            return Ok(Encoded { bytes, quality: q, width: img.w, height: img.h });
        }
        let (w, h) = ((img.w as f64 * 0.85) as u32, (img.h as f64 * 0.85) as u32);
        if w < 64 || h < 64 {
            break;
        }
        img = resize(&img, w, h);
    }
    Err(ImageError::SizeLimit)
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::Rgb;

    /// A detailed test picture (gradients plus noise) that compresses badly.
    pub fn noisy(w: u32, h: u32) -> Rgb {
        let mut px = Vec::with_capacity((w * h * 3) as usize);
        let mut s: u32 = 0x1234_5678;
        for y in 0..h {
            for x in 0..w {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                let n = s & 63;
                px.push(((x * 255 / w.max(1)) + n).min(255) as u8);
                px.push(((y * 255 / h.max(1)) + n).min(255) as u8);
                px.push((((x + y) * 128 / (w + h).max(1)) + n).min(255) as u8);
            }
        }
        Rgb { w, h, px }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::noisy;
    use super::*;

    #[test]
    fn boxes() {
        assert_eq!(inner_box(6000, 4000, [3, 4]), (3000, 4000));
        assert_eq!(inner_box(4000, 6000, [16, 9]), (4000, 2250));
        assert_eq!(outer_box(6000, 4000, [3, 4]), (6000, 8000));
        assert_eq!(outer_box(4000, 6000, [1, 1]), (6000, 6000));
        assert_eq!(scale_to_fit(6000, 4000, 2048), (2048, 1365));
        assert_eq!(scale_to_fit(1000, 800, 2048), (1000, 800));
    }

    #[test]
    fn size_cap_is_strict_and_keeps_icc() {
        let img = noisy(1600, 1200);
        let carry = Carry { icc: Some(vec![7u8; 3000]), exif: None };
        let free = encode(&img, 92, &carry, false).unwrap().len() as u64;
        let max = free / 3;
        let e = encode_capped(img, 92, Some(max), &carry, false).unwrap();
        assert!((e.bytes.len() as u64) < max, "{} < {max}", e.bytes.len());
        assert!(e.quality < 92);
        assert_eq!(carry_icc(&e.bytes), Some(vec![7u8; 3000]));
        // the search stopped at the best value: one step up is too big
        let up = encode(&noisy(e.width, e.height), e.quality + 1, &carry, false).unwrap();
        assert!(up.len() as u64 >= max);
    }

    fn carry_icc(b: &[u8]) -> Option<Vec<u8>> {
        super::carry(b).icc
    }

    #[test]
    fn tiny_limit_shrinks_the_picture() {
        let e = encode_capped(noisy(1600, 1200), 92, Some(60_000), &Carry::default(), false).unwrap();
        assert!(e.bytes.len() < 60_000);
        assert!(e.width < 1600);
    }

    #[test]
    fn crop_and_paste() {
        let img = noisy(40, 20);
        let c = crop_center(&img, 20, 20);
        assert_eq!((c.w, c.h), (20, 20));
        assert_eq!(&c.px[0..3], &img.px[(10 * 3)..(10 * 3 + 3)]);
        let mut bg = solid(50, 50, [255, 255, 255]);
        paste(&mut bg, &c, 5, 5);
        assert_eq!(&bg.px[0..3], &[255, 255, 255]);
        assert_eq!(&bg.px[((5 * 50 + 5) * 3)..((5 * 50 + 5) * 3 + 3)], &c.px[0..3]);
    }

    #[test]
    fn decode_reads_jpeg_and_carry() {
        let carry = Carry { icc: Some(b"profile".to_vec()), exif: Some(b"Exif\0\0MM\0*".to_vec()) };
        let b = encode(&noisy(64, 48), 90, &carry, true).unwrap();
        let (img, c) = decode_master(&b).unwrap();
        assert_eq!((img.w, img.h), (64, 48));
        assert_eq!(c.icc.as_deref(), Some(&b"profile"[..]));
        assert!(c.exif.is_some());
        assert_eq!(decode_master(b"nope").unwrap_err(), ImageError::Decode);
    }
}

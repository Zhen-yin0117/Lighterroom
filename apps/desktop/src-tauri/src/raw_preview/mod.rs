//! Pure-Rust embedded preview extraction (SPEC module C, RFC §5).
//!
//! `open` maps the file, finds every embedded JPEG candidate, keeps the ones
//! that are real DCT JPEGs (SOF0–2) and records the container orientation.
//! `render` turns the best candidate into a display JPEG; `cache` keeps the
//! results in a byte-bounded LRU and renders on a bounded thread pool.

pub mod bmff;
pub mod cache;
pub mod jpeg;
pub mod render;
pub mod tiff;

use serde::Serialize;
use std::path::Path;

/// Reason codes, also the front end's i18n keys `preview.<code>` (RFC §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum PreviewError {
    #[error("no embedded preview")]
    NoneEmbedded,
    #[error("preview codec not supported")]
    UnsupportedCodec,
    #[error("file is damaged")]
    Corrupt,
    #[error("file could not be read")]
    Io,
}

impl PreviewError {
    pub fn code(&self) -> &'static str {
        match self {
            PreviewError::NoneEmbedded => "none_embedded",
            PreviewError::UnsupportedCodec => "unsupported_codec",
            PreviewError::Corrupt => "corrupt",
            PreviewError::Io => "io",
        }
    }
}

/// Long edge below which a preview is "low resolution": shown with a badge,
/// 100% zoom disabled (RFC §5.3).
pub const LOW_RES_LONG_EDGE: u32 = 1600;

#[derive(Debug, Clone)]
pub struct Candidate {
    pub offset: usize,
    pub len: usize,
    pub source: &'static str,
    pub sof: Option<jpeg::Sof>,
}

impl Candidate {
    pub fn new(offset: usize, len: usize, source: &'static str) -> Self {
        Candidate { offset, len, source, sof: None }
    }

    pub fn pixels(&self) -> u64 {
        self.sof.map(|s| s.width as u64 * s.height as u64).unwrap_or(0)
    }

    pub fn long_edge(&self) -> u32 {
        self.sof.map(|s| s.long_edge()).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Jpeg,
    Png,
    Webp,
    Heic,
    Raf,
    Cr3,
    /// ARW, NEF, CR2, DNG, 3FR, ORF, RW2
    Tiff,
}

pub enum Source {
    /// Embedded JPEG candidates, sorted by pixel count (smallest first).
    Jpegs(Vec<Candidate>),
    /// The whole file is a PNG or WebP.
    Image,
}

pub struct Opened {
    pub map: memmap2::Mmap,
    pub format: Format,
    pub orientation: u8,
    pub source: Source,
}

impl Opened {
    pub fn bytes(&self, c: &Candidate) -> &[u8] {
        &self.map[c.offset..c.offset + c.len]
    }

    pub fn largest(&self) -> Option<&Candidate> {
        match &self.source {
            Source::Jpegs(c) => c.last(),
            Source::Image => None,
        }
    }

    /// Smallest candidate whose long edge covers `target`, else the largest
    /// (decoding a 1620 px preview is much faster than a 24 MP one).
    pub fn for_target(&self, target: u32) -> Option<&Candidate> {
        match &self.source {
            Source::Jpegs(c) => c.iter().find(|c| c.long_edge() >= target).or(c.last()),
            Source::Image => None,
        }
    }

    pub fn low_res(&self) -> bool {
        self.largest().is_some_and(|c| c.long_edge() < LOW_RES_LONG_EDGE)
    }
}

pub fn detect(d: &[u8]) -> Option<Format> {
    if d.len() < 16 {
        return None;
    }
    if d[0] == 0xFF && d[1] == 0xD8 {
        return Some(Format::Jpeg);
    }
    if d.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(Format::Png);
    }
    if &d[0..4] == b"RIFF" && &d[8..12] == b"WEBP" {
        return Some(Format::Webp);
    }
    if d.starts_with(b"FUJIFILMCCD-RAW ") {
        return Some(Format::Raf);
    }
    if bmff::is_cr3(d) {
        return Some(Format::Cr3);
    }
    if &d[4..8] == b"ftyp" && matches!(&d[8..12], b"heic" | b"heix" | b"mif1" | b"msf1" | b"heim" | b"heis") {
        return Some(Format::Heic);
    }
    if tiff::Tiff::at(d, 0).is_some() {
        return Some(Format::Tiff);
    }
    None
}

/// Keep only candidates inside the file that are decodable DCT JPEGs, sorted
/// by size; duplicates (same offset) removed.
fn validate(d: &[u8], mut cands: Vec<Candidate>) -> Vec<Candidate> {
    cands.retain_mut(|c| {
        let Some(end) = c.offset.checked_add(c.len) else { return false };
        // Some writers round lengths up; clamp to the file.
        if c.offset >= d.len() || c.len < 4 {
            return false;
        }
        if end > d.len() {
            c.len = d.len() - c.offset;
        }
        c.sof = jpeg::sof(&d[c.offset..c.offset + c.len]);
        c.sof.is_some_and(|s| s.is_previewable())
    });
    cands.sort_by_key(|c| (c.pixels(), c.offset));
    cands.dedup_by_key(|c| c.offset);
    cands
}

/// Inspect bytes already in memory (also used by the tests).
pub fn inspect(d: &[u8]) -> Result<(Format, u8, Option<Vec<Candidate>>), PreviewError> {
    let format = detect(d).ok_or(PreviewError::UnsupportedCodec)?;
    let mut cands = Vec::new();
    let orientation = match format {
        Format::Png | Format::Webp => return Ok((format, 1, None)),
        Format::Heic => return Err(PreviewError::UnsupportedCodec),
        Format::Jpeg => {
            cands.push(Candidate::new(0, d.len(), "file"));
            jpeg::exif_orientation(d)
        }
        Format::Raf => {
            let be = |i: usize| d.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
            if let (Some(o), Some(l)) = (be(0x54), be(0x58)) {
                cands.push(Candidate::new(o, l, "raf_header"));
            }
            // RAF has no outer IFD0: the embedded JPEG's EXIF is the source.
            cands.first().and_then(|c| d.get(c.offset..).and_then(jpeg::exif_orientation))
        }
        Format::Cr3 => bmff::cr3(d, &mut cands),
        Format::Tiff => {
            let t = tiff::Tiff::at(d, 0).ok_or(PreviewError::Corrupt)?;
            t.candidates(&mut cands);
            t.orientation()
        }
    };
    let had_any = !cands.is_empty();
    let cands = validate(d, cands);
    if cands.is_empty() {
        // Something was declared but none of it is a JPEG we can decode
        // (e.g. a DNG 1.7 JPEG XL preview).
        return Err(if had_any { PreviewError::UnsupportedCodec } else { PreviewError::NoneEmbedded });
    }
    Ok((format, orientation.unwrap_or(1), Some(cands)))
}

pub fn open(path: &Path) -> Result<Opened, PreviewError> {
    let file = std::fs::File::open(path).map_err(|_| PreviewError::Io)?;
    // SAFETY: the map is read-only and dropped after rendering. A file being
    // truncated underneath us is the documented memmap risk; the watcher's
    // stability check and Cull's read-only use keep it unlikely.
    let map = unsafe { memmap2::Mmap::map(&file) }.map_err(|_| PreviewError::Io)?;
    let (format, orientation, cands) = inspect(&map)?;
    let source = match cands {
        Some(c) => Source::Jpegs(c),
        None => Source::Image,
    };
    Ok(Opened { map, format, orientation, source })
}

#[cfg(test)]
mod tests {
    use super::bmff::testutil::{bx, uuid_box, UUID_CANON_META, UUID_PREVIEW};
    use super::jpeg::testutil::jpeg;
    use super::tiff::testutil::{Builder, Value::*};
    use super::*;

    fn sizes(c: &[Candidate]) -> Vec<(u32, u32)> {
        c.iter().map(|c| (c.sof.unwrap().width, c.sof.unwrap().height)).collect()
    }

    #[test]
    fn arw_like_tiff_picks_jpeg_from_ifd0_and_subifd() {
        let small = jpeg(160, 120, None);
        let big = jpeg(640, 424, None);
        let mut b = Builder::new();
        b.ifds.push(vec![
            (0x0112, 3, 1, Int(8)),
            (0x014A, 13, 1, IfdOffset(1)),
            (0x0201, 4, 1, BlobOffset(0)),
            (0x0202, 4, 1, BlobLen(0)),
        ]);
        b.ifds.push(vec![(0x0201, 4, 1, BlobOffset(1)), (0x0202, 4, 1, BlobLen(1))]);
        let file = b.build(&[small, big]);
        let (fmt, orient, c) = inspect(&file).unwrap();
        assert_eq!(fmt, Format::Tiff);
        assert_eq!(orient, 8);
        assert_eq!(sizes(&c.unwrap()), vec![(160, 120), (640, 424)]);
    }

    #[test]
    fn cr2_like_lossless_strip_is_excluded() {
        let preview = jpeg(320, 213, None);
        let lossless = vec![0xFF, 0xD8, 0xFF, 0xC3, 0x00, 0x0B, 0x08, 0x10, 0x00, 0x20, 0x00, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xD9];
        let mut b = Builder::new();
        b.ifds.push(vec![
            (0x0103, 3, 1, Int(6)),
            (0x0111, 4, 1, BlobOffset(0)),
            (0x0117, 4, 1, BlobLen(0)),
            (0x014A, 13, 1, IfdOffset(1)),
        ]);
        b.ifds.push(vec![(0x0103, 3, 1, Int(6)), (0x0111, 4, 1, BlobOffset(1)), (0x0117, 4, 1, BlobLen(1))]);
        let file = b.build(&[preview, lossless]);
        let (_, orient, c) = inspect(&file).unwrap();
        assert_eq!(orient, 1, "no orientation tag means upright");
        assert_eq!(sizes(&c.unwrap()), vec![(320, 213)]);
    }

    #[test]
    fn dng_with_only_jpeg_xl_preview_degrades_gracefully() {
        let jxl = vec![0xFF, 0x0A, 1, 2, 3, 4, 5, 6];
        let mut b = Builder::new();
        b.ifds.push(vec![(0x0103, 3, 1, Int(7)), (0x0111, 4, 1, BlobOffset(0)), (0x0117, 4, 1, BlobLen(0))]);
        let file = b.build(&[jxl]);
        assert_eq!(inspect(&file).unwrap_err(), PreviewError::UnsupportedCodec);

        let mut b = Builder::new();
        b.ifds.push(vec![(0x0100, 4, 1, Int(10))]);
        assert_eq!(inspect(&b.build(&[])).unwrap_err(), PreviewError::NoneEmbedded);
    }

    #[test]
    fn rw2_jpg_from_raw_and_orf_maker_note() {
        // RW2: magic 0x55, JPEG stored as UNDEFINED bytes in tag 0x002E
        let j = jpeg(200, 150, Some(3));
        let mut b = Builder::new();
        b.magic = 0x55;
        b.ifds.push(vec![(0x002E, 7, 0, Blob(0)), (0x0112, 3, 1, Int(3))]);
        let (fmt, o, c) = inspect(&b.build(&[j])).unwrap();
        assert_eq!((fmt, o), (Format::Tiff, 3));
        assert_eq!(sizes(&c.unwrap()), vec![(200, 150)]);

        // ORF: ExifIFD -> MakerNote "OLYMPUS\0II" -> 0x2020 -> 0x0101/0x0102
        let preview = jpeg(320, 240, None);
        let mut mn = b"OLYMPUS\0II\x03\0".to_vec();
        // maker note IFD at +12: one entry 0x2020 -> sub-IFD at +30
        mn.extend_from_slice(&1u16.to_le_bytes());
        mn.extend_from_slice(&0x2020u16.to_le_bytes());
        mn.extend_from_slice(&13u16.to_le_bytes());
        mn.extend_from_slice(&1u32.to_le_bytes());
        mn.extend_from_slice(&30u32.to_le_bytes());
        mn.extend_from_slice(&0u32.to_le_bytes()); // len 12+2+12+4 = 30
        // CameraSettings IFD at +30: 2 entries, preview at +60
        mn.extend_from_slice(&2u16.to_le_bytes());
        for (tag, val) in [(0x0101u16, 60u32), (0x0102, preview.len() as u32)] {
            mn.extend_from_slice(&tag.to_le_bytes());
            mn.extend_from_slice(&4u16.to_le_bytes());
            mn.extend_from_slice(&1u32.to_le_bytes());
            mn.extend_from_slice(&val.to_le_bytes());
        }
        mn.extend_from_slice(&0u32.to_le_bytes()); // 30+2+24+4 = 60
        assert_eq!(mn.len(), 60);
        mn.extend_from_slice(&preview);
        let mut b = Builder::new();
        b.magic = 0x4F52;
        b.ifds.push(vec![(0x8769, 4, 1, IfdOffset(1))]);
        b.ifds.push(vec![(0x927C, 7, 0, Blob(0))]);
        let (_, _, c) = inspect(&b.build(&[mn])).unwrap();
        assert_eq!(sizes(&c.unwrap()), vec![(320, 240)]);
    }

    #[test]
    fn raf_header_offset_and_embedded_exif_orientation() {
        let j = jpeg(300, 200, Some(6));
        let mut f = b"FUJIFILMCCD-RAW 0201FF383501".to_vec();
        f.resize(0x100, 0);
        f[0x54..0x58].copy_from_slice(&(0x100u32).to_be_bytes());
        f[0x58..0x5C].copy_from_slice(&(j.len() as u32).to_be_bytes());
        f.extend_from_slice(&j);
        let (fmt, o, c) = inspect(&f).unwrap();
        assert_eq!((fmt, o), (Format::Raf, 6));
        assert_eq!(sizes(&c.unwrap()), vec![(300, 200)]);
    }

    #[test]
    fn cr3_trak_prvw_thmb_and_cmt1_orientation() {
        let full = jpeg(800, 533, None);
        let prvw = jpeg(400, 266, None);
        let thmb = jpeg(160, 106, None);
        // CMT1: a TIFF with orientation 6
        let mut cmt1 = b"II*\0\x08\0\0\0".to_vec();
        cmt1.extend_from_slice(&1u16.to_le_bytes());
        cmt1.extend_from_slice(&0x0112u16.to_le_bytes());
        cmt1.extend_from_slice(&3u16.to_le_bytes());
        cmt1.extend_from_slice(&1u32.to_le_bytes());
        cmt1.extend_from_slice(&[6, 0, 0, 0, 0, 0, 0, 0]);
        let mut thmb_content = vec![0u8; 16];
        thmb_content.extend_from_slice(&thmb);
        let meta = uuid_box(&UUID_CANON_META, &[bx(b"CMT1", &cmt1), bx(b"THMB", &thmb_content)].concat());

        let ftyp = bx(b"ftyp", b"crx \0\0\0\x01crx isom");
        // co64 needs the absolute offset of `full`, which is appended after
        // moov and the preview uuid: build twice to learn the layout.
        let build = |full_at: u64| {
            let mut co64 = vec![0u8; 4];
            co64.extend_from_slice(&1u32.to_be_bytes());
            co64.extend_from_slice(&full_at.to_be_bytes());
            let mut stsz = vec![0u8; 4];
            stsz.extend_from_slice(&0u32.to_be_bytes());
            stsz.extend_from_slice(&1u32.to_be_bytes());
            stsz.extend_from_slice(&(full.len() as u32).to_be_bytes());
            let stbl = bx(b"stbl", &[bx(b"stsz", &stsz), bx(b"co64", &co64)].concat());
            let trak = bx(b"trak", &bx(b"mdia", &bx(b"minf", &stbl)));
            let moov = bx(b"moov", &[meta.clone(), trak].concat());
            let mut prvw_content = vec![0u8; 16];
            prvw_content.extend_from_slice(&prvw);
            let mut pv = vec![0u8; 8];
            pv.extend_from_slice(&bx(b"PRVW", &prvw_content));
            let preview_uuid = uuid_box(&UUID_PREVIEW, &pv);
            let head = [ftyp.clone(), moov, preview_uuid].concat();
            let mdat_header_len = 8;
            let at = (head.len() + mdat_header_len) as u64;
            (head, at)
        };
        let (_, at) = build(0);
        let (head, at2) = build(at);
        assert_eq!(at, at2);
        let file = [head, bx(b"mdat", &full)].concat();
        let (fmt, o, c) = inspect(&file).unwrap();
        assert_eq!((fmt, o), (Format::Cr3, 6));
        assert_eq!(sizes(&c.unwrap()), vec![(160, 106), (400, 266), (800, 533)]);
    }

    #[test]
    fn damaged_files_never_panic() {
        let mut b = Builder::new();
        b.ifds.push(vec![
            (0x0201, 4, 1, Int(0xFFFF_FFF0)),
            (0x0202, 4, 1, Int(0xFFFF_FFFF)),
            (0x014A, 13, 1, Int(0xFFFF_FFFF)),
            (0x8769, 4, 1, Int(8)), // loops back to IFD0
        ]);
        let file = b.build(&[]);
        assert!(inspect(&file).is_err());
        // Every truncation of a valid file must return, not panic.
        let j = jpeg(64, 64, Some(6));
        let mut b = Builder::new();
        b.ifds.push(vec![(0x0201, 4, 1, BlobOffset(0)), (0x0202, 4, 1, BlobLen(0))]);
        let file = b.build(&[j]);
        for n in 0..file.len() {
            let _ = inspect(&file[..n]);
        }
        for n in (0..file.len()).step_by(7) {
            let mut f = file.clone();
            f[n] ^= 0xA5;
            let _ = inspect(&f);
        }
    }
}

//! Bounds-checked TIFF/IFD walking for the TIFF-family RAWs (ARW, NEF, CR2,
//! DNG, 3FR, ORF, RW2) and EXIF blocks (RFC §5.1, §5.2).

use super::Candidate;
use std::collections::HashSet;

const MAX_IFDS: usize = 64;
const MAX_ENTRIES: usize = 4096;

const TAG_COMPRESSION: u16 = 0x0103;
const TAG_STRIP_OFFSETS: u16 = 0x0111;
const TAG_ORIENTATION: u16 = 0x0112;
const TAG_STRIP_BYTES: u16 = 0x0117;
const TAG_SUB_IFDS: u16 = 0x014A;
const TAG_JPEG_OFFSET: u16 = 0x0201;
const TAG_JPEG_LENGTH: u16 = 0x0202;
const TAG_RW2_JPG_FROM_RAW: u16 = 0x002E;
const TAG_EXIF_IFD: u16 = 0x8769;
const TAG_MAKER_NOTE: u16 = 0x927C;
const TAG_OLY_CAMERA_SETTINGS: u16 = 0x2020;
const TAG_OLY_PREVIEW_START: u16 = 0x0101;
const TAG_OLY_PREVIEW_LENGTH: u16 = 0x0102;

#[derive(Debug, Clone, Copy)]
pub struct Tiff<'a> {
    data: &'a [u8],
    /// Offsets inside the TIFF are relative to this position in `data`.
    base: usize,
    le: bool,
    first_ifd: usize,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    tag: u16,
    typ: u16,
    count: u32,
    /// Absolute position of the value (inline or pointed to).
    value_pos: usize,
}

fn type_size(typ: u16) -> usize {
    match typ {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => 1,
    }
}

impl<'a> Tiff<'a> {
    /// A TIFF header at `base`: `II*\0`, `MM\0*`, Olympus `IIRO`/`IIRS`/`MMOR`,
    /// or Panasonic `IIU\0`.
    pub fn at(data: &'a [u8], base: usize) -> Option<Tiff<'a>> {
        let h = data.get(base..base.checked_add(8)?)?;
        let le = match &h[0..2] {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let magic = if le { u16::from_le_bytes([h[2], h[3]]) } else { u16::from_be_bytes([h[2], h[3]]) };
        if !matches!(magic, 42 | 0x4F52 | 0x5352 | 0x0055) {
            return None;
        }
        let t = Tiff { data, base, le, first_ifd: 0 };
        let first = t.u32_abs(base + 4)? as usize;
        Some(Tiff { first_ifd: first, ..t })
    }

    /// A bare IFD with offsets relative to `base` (Olympus maker notes).
    fn raw(data: &'a [u8], base: usize, le: bool, first_ifd: usize) -> Tiff<'a> {
        Tiff { data, base, le, first_ifd }
    }

    fn u16_abs(&self, pos: usize) -> Option<u16> {
        let b = self.data.get(pos..pos.checked_add(2)?)?;
        Some(if self.le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) })
    }

    fn u32_abs(&self, pos: usize) -> Option<u32> {
        let b = self.data.get(pos..pos.checked_add(4)?)?;
        let a = [b[0], b[1], b[2], b[3]];
        Some(if self.le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) })
    }

    fn abs(&self, rel: usize) -> Option<usize> {
        self.base.checked_add(rel)
    }

    /// Entries of the IFD at relative offset `off`, and the next IFD offset.
    fn ifd(&self, off: usize) -> Option<(Vec<Entry>, usize)> {
        let pos = self.abs(off)?;
        let n = self.u16_abs(pos)? as usize;
        if n == 0 || n > MAX_ENTRIES {
            return None;
        }
        let mut entries = Vec::with_capacity(n);
        for k in 0..n {
            let e = pos + 2 + k * 12;
            let tag = self.u16_abs(e)?;
            let typ = self.u16_abs(e + 2)?;
            let count = self.u32_abs(e + 4)?;
            let size = type_size(typ).checked_mul(count as usize)?;
            let value_pos = if size <= 4 { e + 8 } else { self.abs(self.u32_abs(e + 8)? as usize)? };
            entries.push(Entry { tag, typ, count, value_pos });
        }
        let next = self.u32_abs(pos + 2 + n * 12).unwrap_or(0) as usize;
        Some((entries, next))
    }

    /// Integer values of an entry (BYTE/SHORT/LONG/IFD), at most `max`.
    fn ints(&self, e: &Entry, max: usize) -> Vec<u64> {
        let n = (e.count as usize).min(max);
        (0..n)
            .filter_map(|i| match e.typ {
                1 | 7 => self.data.get(e.value_pos + i).map(|b| *b as u64),
                3 => self.u16_abs(e.value_pos + i * 2).map(u64::from),
                4 | 13 => self.u32_abs(e.value_pos + i * 4).map(u64::from),
                _ => None,
            })
            .collect()
    }

    fn first_int(&self, e: &Entry) -> Option<u64> {
        self.ints(e, 1).first().copied()
    }

    /// IFD0 orientation (0x0112), when present and valid.
    pub fn orientation(&self) -> Option<u8> {
        let (entries, _) = self.ifd(self.first_ifd)?;
        let e = entries.iter().find(|e| e.tag == TAG_ORIENTATION)?;
        let o = self.first_int(e)? as u8;
        (1..=8).contains(&o).then_some(o)
    }

    /// Every embedded JPEG candidate reachable from IFD0 (the IFD chain,
    /// SubIFDs, the EXIF IFD and the Olympus maker note).
    pub fn candidates(&self, out: &mut Vec<Candidate>) {
        let mut seen = HashSet::new();
        self.walk(self.first_ifd, out, &mut seen, true);
    }

    fn walk(&self, start: usize, out: &mut Vec<Candidate>, seen: &mut HashSet<(usize, usize)>, follow_chain: bool) {
        let mut off = start;
        while off != 0 && seen.len() < MAX_IFDS && seen.insert((self.base, off)) {
            let Some((entries, next)) = self.ifd(off) else { return };
            self.collect(&entries, out, seen);
            if !follow_chain {
                return;
            }
            off = next;
        }
    }

    fn collect(&self, entries: &[Entry], out: &mut Vec<Candidate>, seen: &mut HashSet<(usize, usize)>) {
        let get = |tag: u16| entries.iter().find(|e| e.tag == tag);

        // JPEGInterchangeFormat / Length
        if let (Some(o), Some(l)) = (get(TAG_JPEG_OFFSET), get(TAG_JPEG_LENGTH)) {
            if let (Some(o), Some(l)) = (self.first_int(o), self.first_int(l)) {
                if let Some(abs) = self.abs(o as usize) {
                    out.push(Candidate::new(abs, l as usize, "tiff_jpeg_if"));
                }
            }
        }
        // Single JPEG strip (CR2 IFD0, DNG previews); lossless strips are
        // filtered later by the SOF check.
        if let Some(c) = get(TAG_COMPRESSION).and_then(|e| self.first_int(e)) {
            if c == 6 || c == 7 {
                if let (Some(o), Some(l)) = (get(TAG_STRIP_OFFSETS), get(TAG_STRIP_BYTES)) {
                    if o.count == 1 && l.count == 1 {
                        if let (Some(o), Some(l)) = (self.first_int(o), self.first_int(l)) {
                            if let Some(abs) = self.abs(o as usize) {
                                out.push(Candidate::new(abs, l as usize, "tiff_strip"));
                            }
                        }
                    }
                }
            }
        }
        // Panasonic RW2: a whole JPEG stored as UNDEFINED bytes.
        if let Some(e) = get(TAG_RW2_JPG_FROM_RAW) {
            if e.typ == 7 {
                out.push(Candidate::new(e.value_pos, e.count as usize, "rw2_jpg_from_raw"));
            }
        }
        if let Some(e) = get(TAG_SUB_IFDS) {
            for o in self.ints(e, 16) {
                self.walk(o as usize, out, seen, false);
            }
        }
        if let Some(e) = get(TAG_EXIF_IFD) {
            if let Some(o) = self.first_int(e) {
                self.walk(o as usize, out, seen, false);
            }
        }
        if let Some(e) = get(TAG_MAKER_NOTE) {
            self.olympus_maker_note(e.value_pos, out, seen);
        }
    }

    /// Olympus "OLYMPUS\0II\x03\0" maker note: offsets are relative to the
    /// maker note start; CameraSettings (0x2020) holds the preview.
    fn olympus_maker_note(&self, pos: usize, out: &mut Vec<Candidate>, seen: &mut HashSet<(usize, usize)>) {
        let Some(head) = self.data.get(pos..pos.saturating_add(12)) else { return };
        if &head[0..8] != b"OLYMPUS\0" {
            return;
        }
        let le = &head[8..10] == b"II";
        let mn = Tiff::raw(self.data, pos, le, 12);
        if !seen.insert((pos, 12)) {
            return;
        }
        let Some((entries, _)) = mn.ifd(12) else { return };
        let Some(cs) = entries.iter().find(|e| e.tag == TAG_OLY_CAMERA_SETTINGS) else { return };
        let Some(cs_off) = mn.first_int(cs) else { return };
        if !seen.insert((pos, cs_off as usize)) {
            return;
        }
        let Some((cs_entries, _)) = mn.ifd(cs_off as usize) else { return };
        let get = |tag: u16| cs_entries.iter().find(|e| e.tag == tag).and_then(|e| mn.first_int(e));
        if let (Some(start), Some(len)) = (get(TAG_OLY_PREVIEW_START), get(TAG_OLY_PREVIEW_LENGTH)) {
            // Relative to the maker note; older bodies relative to the TIFF
            // header. Offer both, the SOF check keeps the real one.
            if let Some(abs) = pos.checked_add(start as usize) {
                out.push(Candidate::new(abs, len as usize, "orf_maker_note"));
            }
            if let Some(abs) = self.abs(start as usize) {
                out.push(Candidate::new(abs, len as usize, "orf_maker_note_tiff"));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    /// Little-endian TIFF builder: IFDs are laid out after the header, blobs
    /// (JPEGs, maker notes) after the IFDs.
    pub struct Builder {
        pub ifds: Vec<Vec<(u16, u16, u32, Value)>>,
        pub magic: u16,
    }

    pub enum Value {
        Int(u32),
        /// Offset of blob #n (relative to the TIFF header).
        BlobOffset(usize),
        BlobLen(usize),
        /// Offset of IFD #n.
        IfdOffset(usize),
        /// Inline/pointed UNDEFINED bytes = blob #n.
        Blob(usize),
    }

    impl Builder {
        pub fn new() -> Self {
            Builder { ifds: Vec::new(), magic: 42 }
        }

        pub fn build(&self, blobs: &[Vec<u8>]) -> Vec<u8> {
            // layout: header(8) | ifds | blob area
            let ifd_size = |n: usize| 2 + n * 12 + 4;
            let mut ifd_pos = Vec::new();
            let mut p = 8usize;
            for ifd in &self.ifds {
                ifd_pos.push(p);
                p += ifd_size(ifd.len());
            }
            let mut blob_pos = Vec::new();
            for b in blobs {
                blob_pos.push(p);
                p += b.len();
            }
            let mut out = Vec::with_capacity(p);
            out.extend_from_slice(b"II");
            out.extend_from_slice(&self.magic.to_le_bytes());
            out.extend_from_slice(&(ifd_pos.first().copied().unwrap_or(0) as u32).to_le_bytes());
            for ifd in &self.ifds {
                out.extend_from_slice(&(ifd.len() as u16).to_le_bytes());
                for (tag, typ, count, v) in ifd {
                    out.extend_from_slice(&tag.to_le_bytes());
                    out.extend_from_slice(&typ.to_le_bytes());
                    let (count, val) = match v {
                        Value::Int(x) => (*count, *x),
                        Value::BlobOffset(n) => (*count, blob_pos[*n] as u32),
                        Value::BlobLen(n) => (*count, blobs[*n].len() as u32),
                        Value::IfdOffset(n) => (*count, ifd_pos[*n] as u32),
                        Value::Blob(n) => (blobs[*n].len() as u32, blob_pos[*n] as u32),
                    };
                    out.extend_from_slice(&count.to_le_bytes());
                    if *typ == 3 && count == 1 {
                        out.extend_from_slice(&(val as u16).to_le_bytes());
                        out.extend_from_slice(&[0, 0]);
                    } else {
                        out.extend_from_slice(&val.to_le_bytes());
                    }
                }
                out.extend_from_slice(&0u32.to_le_bytes()); // next IFD: patched by callers if needed
            }
            for b in blobs {
                out.extend_from_slice(b);
            }
            out
        }
    }
}

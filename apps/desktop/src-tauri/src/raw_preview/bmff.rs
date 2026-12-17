//! Canon CR3 (ISO base media file format) preview candidates, RFC §5.2:
//! ① moov/trak[0] full-size JPEG (co64 + stsz), ② PRVW in the top-level
//! preview uuid, ③ THMB in the moov metadata uuid. Orientation from CMT1.

use super::tiff::Tiff;
use super::Candidate;

pub(crate) const UUID_PREVIEW: [u8; 16] = [
    0xea, 0xf4, 0x2b, 0x5e, 0x1c, 0x98, 0x4b, 0x88, 0xb9, 0xfb, 0xb7, 0xdc, 0x40, 0x6e, 0x4d, 0x16,
];
pub(crate) const UUID_CANON_META: [u8; 16] = [
    0x85, 0xc0, 0xb6, 0x87, 0x82, 0x0f, 0x11, 0xe0, 0x81, 0x11, 0xf4, 0xce, 0x46, 0x2b, 0x6a, 0x48,
];

#[derive(Debug, Clone, Copy)]
struct Atom {
    kind: [u8; 4],
    uuid: Option<[u8; 16]>,
    /// Content start (after header and uuid) and end, absolute.
    start: usize,
    end: usize,
}

fn be32(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i.checked_add(4)?).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn be64(d: &[u8], i: usize) -> Option<u64> {
    d.get(i..i.checked_add(8)?).map(|b| u64::from_be_bytes(b.try_into().unwrap()))
}

/// Child boxes of the range `start..end`.
fn children(d: &[u8], start: usize, end: usize) -> Vec<Atom> {
    let mut out = Vec::new();
    let mut p = start;
    let end = end.min(d.len());
    while p + 8 <= end && out.len() < 256 {
        let Some(size32) = be32(d, p) else { break };
        let kind: [u8; 4] = d[p + 4..p + 8].try_into().unwrap();
        let (size, mut header) = match size32 {
            0 => ((end - p) as u64, 8usize),
            1 => match be64(d, p + 8) {
                Some(s) => (s, 16),
                None => break,
            },
            s => (s as u64, 8),
        };
        let Some(box_end) = p.checked_add(size as usize) else { break };
        if size < header as u64 || box_end > end {
            break;
        }
        let mut uuid = None;
        if &kind == b"uuid" {
            let Some(u) = d.get(p + header..p + header + 16) else { break };
            uuid = Some(u.try_into().unwrap());
            header += 16;
        }
        out.push(Atom { kind, uuid, start: p + header, end: box_end });
        p = box_end;
    }
    out
}

fn find<'b>(boxes: &'b [Atom], kind: &[u8; 4]) -> Option<&'b Atom> {
    boxes.iter().find(|b| &b.kind == kind)
}

pub fn is_cr3(d: &[u8]) -> bool {
    d.len() >= 12 && &d[4..8] == b"ftyp" && &d[8..12] == b"crx "
}

/// The JPEG inside a PRVW/THMB box starts within its first few header bytes.
fn jpeg_in(d: &[u8], b: &Atom, source: &'static str) -> Option<Candidate> {
    let scan_end = (b.start + 64).min(b.end);
    let head = d.get(b.start..scan_end)?;
    let at = head.windows(2).position(|w| w == [0xFF, 0xD8])?;
    let pos = b.start + at;
    Some(Candidate::new(pos, b.end - pos, source))
}

/// Returns candidates and the CMT1 orientation.
pub fn cr3(d: &[u8], out: &mut Vec<Candidate>) -> Option<u8> {
    let top = children(d, 0, d.len());
    let mut orientation = None;

    if let Some(moov) = find(&top, b"moov") {
        let moov_children = children(d, moov.start, moov.end);
        // ③ THMB and CMT1 in the Canon metadata uuid
        if let Some(meta) = moov_children.iter().find(|b| b.uuid == Some(UUID_CANON_META)) {
            let inner = children(d, meta.start, meta.end);
            if let Some(cmt1) = find(&inner, b"CMT1") {
                orientation = Tiff::at(d, cmt1.start).and_then(|t| t.orientation());
            }
            if let Some(thmb) = find(&inner, b"THMB") {
                out.extend(jpeg_in(d, thmb, "cr3_thmb"));
            }
        }
        // ① first track: full-size JPEG
        if let Some(trak) = find(&moov_children, b"trak") {
            let stbl = [b"mdia", b"minf", b"stbl"].iter().try_fold(*trak, |b, kind| {
                children(d, b.start, b.end).into_iter().find(|c| &c.kind == *kind)
            });
            if let Some(stbl) = stbl {
                let inner = children(d, stbl.start, stbl.end);
                let offset = find(&inner, b"co64").and_then(|b| be64(d, b.start + 8));
                // stsz: version/flags, sample_size, count, then sizes
                let size = find(&inner, b"stsz").and_then(|b| {
                    let fixed = be32(d, b.start + 4)?;
                    if fixed != 0 {
                        Some(fixed)
                    } else {
                        be32(d, b.start + 12)
                    }
                });
                if let (Some(o), Some(s)) = (offset, size) {
                    out.push(Candidate::new(o as usize, s as usize, "cr3_trak0"));
                }
            }
        }
    }
    // ② PRVW in the top-level preview uuid (8 bytes of header, then boxes)
    if let Some(pv) = top.iter().find(|b| b.uuid == Some(UUID_PREVIEW)) {
        let inner = children(d, pv.start + 8, pv.end);
        if let Some(prvw) = find(&inner, b"PRVW") {
            out.extend(jpeg_in(d, prvw, "cr3_prvw"));
        }
    }
    orientation
}

#[cfg(test)]
pub(crate) mod testutil {
    pub fn bx(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut v = ((content.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(content);
        v
    }

    pub fn uuid_box(uuid: &[u8; 16], content: &[u8]) -> Vec<u8> {
        let mut c = uuid.to_vec();
        c.extend_from_slice(content);
        bx(b"uuid", &c)
    }

    pub(crate) use super::{UUID_CANON_META, UUID_PREVIEW};
}

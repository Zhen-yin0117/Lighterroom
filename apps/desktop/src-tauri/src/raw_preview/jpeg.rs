//! JPEG marker scanning: frame size and type (RFC §5.1) and EXIF orientation.

use super::tiff::Tiff;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sof {
    pub width: u32,
    pub height: u32,
    /// Marker byte: 0xC0 baseline, 0xC1 extended, 0xC2 progressive, 0xC3 lossless…
    pub marker: u8,
}

impl Sof {
    /// Only DCT JPEGs we can decode. SOF3 (lossless) is the RAW data itself
    /// in CR2 and many DNGs, never a preview.
    pub fn is_previewable(&self) -> bool {
        matches!(self.marker, 0xC0..=0xC2) && self.width > 0 && self.height > 0
    }

    pub fn long_edge(&self) -> u32 {
        self.width.max(self.height)
    }
}

fn be16(d: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_be_bytes([*d.get(i)?, *d.get(i + 1)?]) as usize)
}

/// Walk markers up to the first SOFn. `None` when this is not a JPEG or the
/// header is cut short.
pub fn sof(data: &[u8]) -> Option<Sof> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    let mut guard = 0;
    while i + 4 <= data.len() && guard < 1024 {
        guard += 1;
        if data[i] != 0xFF {
            return None;
        }
        // fill bytes
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        let marker = *data.get(i)?;
        i += 1;
        match marker {
            0xD8 | 0x01 | 0xD0..=0xD7 => continue,
            0xD9 | 0xDA => return None, // reached scan data without a frame header
            _ => {}
        }
        let len = be16(data, i)?;
        if len < 2 {
            return None;
        }
        let is_sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_sof {
            let height = be16(data, i + 3)? as u32;
            let width = be16(data, i + 5)? as u32;
            return Some(Sof { width, height, marker });
        }
        i = i.checked_add(len)?;
    }
    None
}

/// Orientation (1–8) from a JPEG's own APP1 EXIF, if any.
pub fn exif_orientation(data: &[u8]) -> Option<u8> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    for _ in 0..64 {
        if *data.get(i)? != 0xFF {
            return None;
        }
        let marker = *data.get(i + 1)?;
        if marker == 0xDA || marker == 0xD9 {
            return None;
        }
        let len = be16(data, i + 2)?;
        let body = i + 4;
        if marker == 0xE1 && data.get(body..body + 6) == Some(b"Exif\0\0") {
            let tiff = Tiff::at(data, body + 6)?;
            return tiff.orientation();
        }
        i = i.checked_add(2 + len)?;
    }
    None
}

#[cfg(test)]
pub(crate) mod testutil {
    /// A real baseline JPEG of the given size (solid grey), optionally with
    /// an EXIF orientation.
    pub fn jpeg(width: u16, height: u16, orientation: Option<u16>) -> Vec<u8> {
        let pixels = vec![128u8; width as usize * height as usize * 3];
        let mut out = Vec::new();
        let enc = jpeg_encoder::Encoder::new(&mut out, 80);
        enc.encode(&pixels, width, height, jpeg_encoder::ColorType::Rgb).unwrap();
        if let Some(o) = orientation {
            // Insert APP1 Exif with IFD0 { 0x0112 = o } right after SOI.
            let mut tiff = b"II*\0\x08\0\0\0".to_vec();
            tiff.extend_from_slice(&1u16.to_le_bytes());
            tiff.extend_from_slice(&0x0112u16.to_le_bytes());
            tiff.extend_from_slice(&3u16.to_le_bytes());
            tiff.extend_from_slice(&1u32.to_le_bytes());
            tiff.extend_from_slice(&o.to_le_bytes());
            tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
            let mut app1 = vec![0xFF, 0xE1];
            app1.extend_from_slice(&((tiff.len() + 8) as u16).to_be_bytes());
            app1.extend_from_slice(b"Exif\0\0");
            app1.extend_from_slice(&tiff);
            out.splice(2..2, app1);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::jpeg;
    use super::*;

    #[test]
    fn reads_frame_size_and_orientation() {
        let j = jpeg(64, 48, Some(6));
        let s = sof(&j).unwrap();
        assert_eq!((s.width, s.height), (64, 48));
        assert!(s.is_previewable());
        assert_eq!(exif_orientation(&j), Some(6));
        assert_eq!(exif_orientation(&jpeg(8, 8, None)), None);
    }

    #[test]
    fn rejects_lossless_and_garbage() {
        // SOI + SOF3 (lossless) header
        let lossless = [0xFF, 0xD8, 0xFF, 0xC3, 0x00, 0x0B, 0x08, 0x00, 0x10, 0x00, 0x20, 0x01, 0x01, 0x11, 0x00];
        let s = sof(&lossless).unwrap();
        assert_eq!(s.marker, 0xC3);
        assert!(!s.is_previewable());
        assert_eq!(sof(b"not a jpeg"), None);
        assert_eq!(sof(&[0xFF, 0xD8, 0xFF]), None);
        assert_eq!(sof(&[0xFF, 0xD8, 0xFF, 0xE0, 0xFF, 0xFF]), None, "length past the end");
    }
}

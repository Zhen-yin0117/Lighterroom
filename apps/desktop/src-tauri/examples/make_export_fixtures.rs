//! Large detailed JPEGs with camera EXIF, for testing the export pipeline
//! in Lightroom Classic. `cargo run --release --example make_export_fixtures -- <dir> [count]`
use std::path::PathBuf;

/// Minimal big-endian TIFF/EXIF writer: IFD0 (Make, Model, ExifIFD) and an
/// Exif IFD (ExposureTime, FNumber, ISO, DateTimeOriginal, FocalLength, LensModel).
#[allow(clippy::too_many_arguments)]
fn exif(make: &str, model: &str, lens: &str, exposure: (u32, u32), f: (u32, u32), iso: u16, focal: (u32, u32), date: &str) -> Vec<u8> {
    enum V<'a> { Ascii(&'a str), Short(u16), Rational(u32, u32), Long(u32) }
    fn ifd(entries: &[(u16, V)], base: u32, next_data: &mut Vec<u8>) -> Vec<u8> {
        // base: offset of this IFD from TIFF start
        let n = entries.len() as u32;
        let data_start = base + 2 + n * 12 + 4;
        let mut out = Vec::new();
        out.extend((n as u16).to_be_bytes());
        for (tag, v) in entries {
            out.extend(tag.to_be_bytes());
            match v {
                V::Ascii(s) => {
                    let mut b = s.as_bytes().to_vec();
                    b.push(0);
                    out.extend(2u16.to_be_bytes());
                    out.extend((b.len() as u32).to_be_bytes());
                    if b.len() <= 4 {
                        b.resize(4, 0);
                        out.extend(b);
                    } else {
                        out.extend((data_start + next_data.len() as u32).to_be_bytes());
                        next_data.extend(b);
                        if next_data.len() % 2 == 1 { next_data.push(0); }
                    }
                }
                V::Short(x) => {
                    out.extend(3u16.to_be_bytes());
                    out.extend(1u32.to_be_bytes());
                    out.extend(x.to_be_bytes());
                    out.extend([0, 0]);
                }
                V::Long(x) => {
                    out.extend(4u16.to_be_bytes());
                    out.extend(1u32.to_be_bytes());
                    out.extend(x.to_be_bytes());
                }
                V::Rational(a, b) => {
                    out.extend(5u16.to_be_bytes());
                    out.extend(1u32.to_be_bytes());
                    out.extend((data_start + next_data.len() as u32).to_be_bytes());
                    next_data.extend(a.to_be_bytes());
                    next_data.extend(b.to_be_bytes());
                }
            }
        }
        out.extend(0u32.to_be_bytes());
        out
    }
    // Exif IFD placed after IFD0 + its data; compute IFD0 first with a placeholder.
    let ifd0_entries = |exif_off: u32| vec![(0x010Fu16, V::Ascii(make)), (0x0110, V::Ascii(model)), (0x0112, V::Short(1)), (0x8769, V::Long(exif_off))];
    let mut d0 = Vec::new();
    let probe = ifd(&ifd0_entries(0), 8, &mut d0);
    let exif_off = 8 + probe.len() as u32 + d0.len() as u32;
    let mut d0 = Vec::new();
    let i0 = ifd(&ifd0_entries(exif_off), 8, &mut d0);
    let mut d1 = Vec::new();
    let i1 = ifd(
        &[
            (0x829A, V::Rational(exposure.0, exposure.1)),
            (0x829D, V::Rational(f.0, f.1)),
            (0x8827, V::Short(iso)),
            (0x9003, V::Ascii(date)),
            (0x920A, V::Rational(focal.0, focal.1)),
            (0xA434, V::Ascii(lens)),
        ],
        exif_off,
        &mut d1,
    );
    let mut t = b"Exif\0\0MM\0\x2a\0\0\0\x08".to_vec();
    t.extend(i0);
    t.extend(d0);
    t.extend(i1);
    t.extend(d1);
    t
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(args.get(1).expect("dir"));
    let count: u32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    std::fs::create_dir_all(&dir).unwrap();
    let cams = [
        ("SONY", "ILCE-7RM5", "FE 35mm F1.4 GM", (1, 250), (14, 10), 200u16, (35, 1)),
        ("FUJIFILM", "X-T5", "XF23mmF1.4 R LM WR", (1, 1000), (28, 10), 125, (23, 1)),
        ("NIKON CORPORATION", "NIKON Z 8", "NIKKOR Z 50mm f/1.8 S", (1, 60), (8, 1), 800, (50, 1)),
    ];
    let (w, h) = (6000u32, 4000u32);
    for i in 0..count {
        let (mk, md, lens, ex, f, iso, fl) = cams[(i as usize) % cams.len()];
        let mut px = Vec::with_capacity((w * h * 3) as usize);
        let mut s: u32 = 0x9E37_79B9 ^ (i * 7919 + 1);
        for y in 0..h {
            for x in 0..w {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                let n = (s & 31) as i32 - 16;
                let fx = x as f32 / w as f32;
                let fy = y as f32 / h as f32;
                let wave = ((fx * 40.0 + i as f32).sin() * (fy * 25.0).cos() * 40.0) as i32;
                let r = (60.0 + 150.0 * fy) as i32 + wave + n;
                let g = (90.0 + 90.0 * fx) as i32 - wave / 2 + n;
                let b = (170.0 - 100.0 * fy) as i32 + n;
                px.extend([r.clamp(0, 255) as u8, g.clamp(0, 255) as u8, b.clamp(0, 255) as u8]);
            }
        }
        let mut out = Vec::new();
        let mut enc = jpeg_encoder::Encoder::new(&mut out, 95);
        let date = format!("2026:12:1{} 1{}:2{}:00", i % 9, i % 9, i % 6);
        enc.add_app_segment(1, exif(mk, md, lens, ex, f, iso, fl, &date)).unwrap();
        enc.encode(&px, w as u16, h as u16, jpeg_encoder::ColorType::Rgb).unwrap();
        let path = dir.join(format!("BIG_{:04}.jpg", i + 1));
        std::fs::write(&path, &out).unwrap();
        println!("{} {} MB", path.display(), out.len() / 1_000_000);
    }
}

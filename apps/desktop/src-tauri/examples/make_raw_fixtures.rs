//! Developer tool: write N ARW-style test files (TIFF container, 1616x1080
//! JPEG in IFD0, 6000x4000 JPEG in a SubIFD, some rotated) for Cull speed
//! tests without real camera files.
//! cargo run --release --example make_raw_fixtures -- <dir> <count>

use rayon::prelude::*;

fn image(w: u32, h: u32, seed: u32) -> Vec<u8> {
    let mut px = vec![0u8; (w * h * 3) as usize];
    let mut x: u32 = seed.wrapping_mul(2654435761) | 1;
    for y in 0..h {
        for xx in 0..w {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let n = (x & 31) as i32 - 16; // sensor-like noise
            let i = ((y * w + xx) * 3) as usize;
            let fx = xx as f32 / w as f32;
            let fy = y as f32 / h as f32;
            let base = [
                60.0 + 150.0 * fx + (seed % 7) as f32 * 8.0,
                50.0 + 120.0 * fy,
                90.0 + 100.0 * (1.0 - fx) * fy,
            ];
            // a frame number bar so images are visibly different
            let bar = ((xx / (w / 40)) as u32) < (seed % 40) && y < h / 12;
            for c in 0..3 {
                let v = if bar { 235.0 } else { base[c] } as i32 + n;
                px[i + c] = v.clamp(0, 255) as u8;
            }
        }
    }
    let mut out = Vec::new();
    jpeg_encoder::Encoder::new(&mut out, 90)
        .encode(&px, w as u16, h as u16, jpeg_encoder::ColorType::Rgb)
        .unwrap();
    out
}

fn entry(out: &mut Vec<u8>, tag: u16, typ: u16, count: u32, value: u32) {
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&typ.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    if typ == 3 {
        out.extend_from_slice(&(value as u16).to_le_bytes());
        out.extend_from_slice(&[0, 0]);
    } else {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(&args[1]);
    let count: u32 = args.get(2).and_then(|n| n.parse().ok()).unwrap_or(100);
    std::fs::create_dir_all(&dir).unwrap();
    (1..=count).into_par_iter().for_each(|i| {
        let small = image(1616, 1080, i);
        let big = image(6000, 4000, i);
        let orientation = match i % 10 { 3 => 6, 7 => 8, _ => 1 };
        let (ifd0, ifd1, small_at) = (8u32, 62u32, 92u32);
        let big_at = small_at + small.len() as u32;
        let mut f = b"II*\0".to_vec();
        f.extend_from_slice(&ifd0.to_le_bytes());
        f.extend_from_slice(&4u16.to_le_bytes());
        entry(&mut f, 0x0112, 3, 1, orientation);
        entry(&mut f, 0x014A, 13, 1, ifd1);
        entry(&mut f, 0x0201, 4, 1, small_at);
        entry(&mut f, 0x0202, 4, 1, small.len() as u32);
        f.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(f.len() as u32, ifd1);
        f.extend_from_slice(&2u16.to_le_bytes());
        entry(&mut f, 0x0201, 4, 1, big_at);
        entry(&mut f, 0x0202, 4, 1, big.len() as u32);
        f.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(f.len() as u32, small_at);
        f.extend_from_slice(&small);
        f.extend_from_slice(&big);
        std::fs::write(dir.join(format!("LRT_{i:04}.ARW")), f).unwrap();
    });
    println!("wrote {count} files to {}", dir.display());
}

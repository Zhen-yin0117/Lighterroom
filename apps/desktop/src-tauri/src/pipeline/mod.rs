//! Export pipeline (SPEC module D, RFC §4): LrC renders a master, this
//! module makes every output of a preset from it in parallel.

pub mod frame;
pub mod image;
pub mod jobs;
pub mod preset;

use frame::{FrameError, FrameTemplate, Fields};
use image::{blurred_background, crop_center, encode_capped, inner_box, outer_box, paste, resize, solid, Carry, Encoded, ImageError, Rgb};
use preset::{Fit, Output};

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum RenderError {
    #[error(transparent)]
    Image(#[from] ImageError),
    #[error(transparent)]
    Frame(#[from] FrameError),
}

/// Size of what the frame (if any) makes of a photo of this size.
fn content_size(frame: Option<&FrameTemplate>, w: u32, h: u32) -> (u32, u32) {
    match frame {
        Some(t) => {
            let l = frame::Layout::new(t, w, h);
            (l.width, l.height)
        }
        None => (w, h),
    }
}

fn canvas_size(o: &Output, frame: Option<&FrameTemplate>, w: u32, h: u32) -> (u32, u32) {
    let (cw, ch) = content_size(frame, w, h);
    match (o.aspect, o.fit) {
        (Some(a), Fit::PadWhite | Fit::PadBlur) => outer_box(cw, ch, a),
        _ => (cw, ch),
    }
}

/// Make one derived output from the decoded master:
/// crop to ratio → scale so the final long edge fits → frame → pad to
/// ratio → JPEG under the size limit.
pub fn render_output(master: &Rgb, carry: &Carry, o: &Output, frame: Option<&FrameTemplate>, fields: &Fields) -> Result<Encoded, RenderError> {
    let cropped;
    let base: &Rgb = match (o.aspect, o.fit) {
        (Some(a), Fit::Crop) => {
            let (w, h) = inner_box(master.w, master.h, a);
            cropped = crop_center(master, w, h);
            &cropped
        }
        _ => master,
    };
    let (cw, ch) = canvas_size(o, frame, base.w, base.h);
    let photo = match o.long_edge {
        Some(l) if cw.max(ch) > l => {
            let f = l as f64 / cw.max(ch) as f64;
            let w = ((base.w as f64 * f).round() as u32).max(1);
            let h = ((base.h as f64 * f).round() as u32).max(1);
            resize(base, w, h)
        }
        _ => Rgb { w: base.w, h: base.h, px: base.px.clone() },
    };
    let content = match frame {
        Some(t) => frame::render(t, &photo, fields)?,
        None => photo,
    };
    let finished = match (o.aspect, o.fit) {
        (Some(a), Fit::PadWhite | Fit::PadBlur) => {
            let (w, h) = outer_box(content.w, content.h, a);
            if (w, h) == (content.w, content.h) {
                content
            } else {
                let mut bg = if o.fit == Fit::PadBlur { blurred_background(&content, w, h) } else { solid(w, h, [255, 255, 255]) };
                paste(&mut bg, &content, (w - content.w) / 2, (h - content.h) / 2);
                bg
            }
        }
        _ => content,
    };
    let max = o.max_kb.map(|kb| kb as u64 * 1000);
    Ok(encode_capped(finished, o.quality, max, carry, o.keep_exif)?)
}

#[cfg(test)]
mod tests {
    use super::image::testutil::noisy;
    use super::preset::{defaults, OutputKind};
    use super::*;

    fn out(aspect: Option<[u32; 2]>, fit: Fit, long: Option<u32>, frame: Option<&str>, max_kb: Option<u32>) -> Output {
        Output {
            id: "t".into(),
            label: "t".into(),
            kind: OutputKind::Derived,
            suffix: "t".into(),
            aspect,
            fit,
            long_edge: long,
            frame: frame.map(str::to_string),
            max_kb,
            quality: 92,
            keep_exif: false,
        }
    }

    fn dims(e: &Encoded) -> (u32, u32) {
        let (img, _) = image::decode_master(&e.bytes).unwrap();
        (img.w, img.h)
    }

    #[test]
    fn ratios_and_long_edges() {
        let master = noisy(1800, 1200);
        let c = Carry::default();
        let f = Fields::sample();
        let e = render_output(&master, &c, &out(Some([3, 4]), Fit::Crop, Some(800), None, None), None, &f).unwrap();
        assert_eq!(dims(&e), (600, 800));
        let e = render_output(&master, &c, &out(Some([9, 16]), Fit::PadBlur, Some(1600), None, None), None, &f).unwrap();
        assert_eq!(dims(&e), (900, 1600));
        let e = render_output(&master, &c, &out(Some([1, 1]), Fit::PadWhite, None, None, None), None, &f).unwrap();
        assert_eq!(dims(&e), (1800, 1800));
        // never upscales
        let e = render_output(&master, &c, &out(None, Fit::Crop, Some(4000), None, None), None, &f).unwrap();
        assert_eq!(dims(&e), (1800, 1200));
    }

    #[test]
    fn framed_output_fits_long_edge_and_size_limit() {
        let master = noisy(2400, 1600);
        let lib = frame::FrameLibrary::new("/nonexistent".into());
        let t = lib.get("classic-white").unwrap();
        let o = out(None, Fit::Crop, Some(1200), Some("classic-white"), Some(300));
        let e = render_output(&master, &Carry::default(), &o, Some(&t), &Fields::sample()).unwrap();
        let (w, h) = dims(&e);
        assert!(w.max(h) <= 1201 && w.max(h) >= 1195, "{w}x{h}");
        assert!(h > w * 2 / 3, "has a bottom bar");
        assert!(e.bytes.len() < 300_000);
        let o = out(Some([1, 1]), Fit::PadWhite, Some(1000), Some("darkroom"), None);
        let t = lib.get("darkroom").unwrap();
        let e = render_output(&master, &Carry::default(), &o, Some(&t), &Fields::sample()).unwrap();
        let (w, h) = dims(&e);
        assert_eq!(w, h);
        assert!(w <= 1001);
    }

    #[test]
    fn default_presets_reference_existing_frames() {
        let lib = frame::FrameLibrary::new("/nonexistent".into());
        for p in defaults() {
            for o in p.outputs {
                if let Some(f) = o.frame {
                    lib.get(&f).unwrap();
                }
            }
        }
    }
}

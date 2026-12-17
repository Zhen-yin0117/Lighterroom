//! Render every built-in frame on a picture to see how it looks.
//! `cargo run --release --example frame_probe -- <photo.jpg|-> <out-dir>`
use lighterroom_lib::pipeline::{frame, image, preset, render_output};
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = PathBuf::from(args.get(2).expect("out dir"));
    std::fs::create_dir_all(&out).unwrap();
    let data = std::fs::read(&args[1]).expect("photo");
    let (img, carry) = image::decode_master(&data).expect("decodable");
    let lib = frame::FrameLibrary::new(PathBuf::from("/nonexistent"));
    let fields = frame::Fields::sample_with(&preset::FrameOptions { signature: "© Zhen".into(), hide: vec![] });
    for p in preset::defaults() {
        for o in &p.outputs {
            if o.kind == preset::OutputKind::Original {
                continue;
            }
            let t = o.frame.as_ref().map(|f| lib.get(f).unwrap());
            let t0 = std::time::Instant::now();
            let e = render_output(&img, &carry, o, t.as_ref(), &fields).unwrap();
            println!("{:>10} {:>5}x{:<5} q{:<3} {:>7} KB  {:?}", o.id, e.width, e.height, e.quality, e.bytes.len() / 1000, t0.elapsed());
            std::fs::write(out.join(format!("{}_{}.jpg", p.id, o.id)), &e.bytes).unwrap();
        }
    }
}

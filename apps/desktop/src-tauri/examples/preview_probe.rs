//! Developer tool: inspect files and time preview rendering.
//! cargo run --release --example preview_probe -- <files...>

use lighterroom_lib::raw_preview::{self, render::{render_opened, Variant}};
use std::time::Instant;

fn main() {
    for arg in std::env::args().skip(1) {
        let path = std::path::Path::new(&arg);
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let t0 = Instant::now();
        match raw_preview::open(path) {
            Err(e) => println!("{name}: {}", e.code()),
            Ok(o) => {
                let opened_ms = t0.elapsed().as_secs_f64() * 1e3;
                let sizes: Vec<String> = match &o.source {
                    raw_preview::Source::Jpegs(c) => c.iter().map(|c| format!("{}x{} {}", c.sof.unwrap().width, c.sof.unwrap().height, c.source)).collect(),
                    raw_preview::Source::Image => vec!["image".into()],
                };
                let mut line = format!("{name}: {:?} orient={} [{}] open={opened_ms:.1}ms", o.format, o.orientation, sizes.join(", "));
                for v in [Variant::Thumb, Variant::Fit(2560), Variant::Full] {
                    let t = Instant::now();
                    match render_opened(&o, v) {
                        Ok(r) => line += &format!(" {v:?}={}x{} {:.0}ms", r.width, r.height, t.elapsed().as_secs_f64() * 1e3),
                        Err(e) => line += &format!(" {v:?}={}", e.code()),
                    }
                }
                println!("{line}");
            }
        }
    }
}

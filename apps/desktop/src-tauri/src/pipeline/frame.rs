//! SVG nameplate frames (SPEC module D.3), rendered with resvg.
//! Template format: `templates/frames/README.md`.

use super::image::{paste, Rgb};
use super::preset::FrameOptions;
use crate::ipc::protocol::ExportPhotoMeta;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const BUILTIN: [(&str, &str); 3] = [
    ("classic-white", include_str!("../../../../../templates/frames/classic-white.svg")),
    ("darkroom", include_str!("../../../../../templates/frames/darkroom.svg")),
    ("polaroid", include_str!("../../../../../templates/frames/polaroid.svg")),
];

/// System fonts, loaded once on first use (takes a moment).
static FONTS: LazyLock<resvg::usvg::FontdbResolver> = LazyLock::new(resvg::usvg::FontdbResolver::system);

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum FrameError {
    #[error("unknown frame template {0}")]
    Unknown(String),
    #[error("template has no data-lr-pad=\"top right bottom left\"")]
    NoPad,
    #[error("template is not valid SVG: {0}")]
    Svg(String),
    #[error("framed image would be too large")]
    TooLarge,
    #[error("could not save template: {0}")]
    Io(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameTemplate {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    #[serde(skip)]
    pub svg: String,
    /// top, right, bottom, left in units (photo long edge = 1000).
    pub pad: [f64; 4],
}

fn attr<'a>(svg: &'a str, name: &str) -> Option<&'a str> {
    let key = format!("{name}=\"");
    let start = svg.find(&key)? + key.len();
    let len = svg[start..].find('"')?;
    Some(&svg[start..start + len])
}

impl FrameTemplate {
    pub fn parse(id: &str, svg: &str, builtin: bool) -> Result<FrameTemplate, FrameError> {
        let pad: Vec<f64> = attr(svg, "data-lr-pad")
            .ok_or(FrameError::NoPad)?
            .split_whitespace()
            .map(|v| v.parse::<f64>())
            .collect::<Result<_, _>>()
            .map_err(|_| FrameError::NoPad)?;
        let pad: [f64; 4] = pad.try_into().map_err(|_| FrameError::NoPad)?;
        if pad.iter().any(|v| !(0.0..=2000.0).contains(v)) {
            return Err(FrameError::NoPad);
        }
        let name = attr(svg, "data-lr-name").unwrap_or(id).to_string();
        let t = FrameTemplate { id: id.to_string(), name, builtin, svg: svg.to_string(), pad };
        // Make sure it renders before accepting it.
        t.tree(&Layout::new(&t, 300, 200), &Fields::sample())?;
        Ok(t)
    }

    fn tree(&self, l: &Layout, f: &Fields) -> Result<resvg::usvg::Tree, FrameError> {
        let svg = l.fill(&self.svg, f);
        let resolvers = resvg::usvg::Resolvers { font: &*FONTS, ..resvg::usvg::Resolvers::default() };
        // No external files: templates may come from other people.
        let opt = resvg::usvg::Options { resources_dir: None, ..resvg::usvg::Options::default() };
        resvg::usvg::Tree::from_str(&svg, &opt, &resolvers).map_err(|e| FrameError::Svg(e.to_string()))
    }
}

/// Text values for a template, already formatted.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fields {
    pub make: String,
    pub model: String,
    pub camera: String,
    pub lens: String,
    pub focal: String,
    pub aperture: String,
    pub shutter: String,
    pub iso: String,
    pub params: String,
    pub date: String,
    pub signature: String,
    pub title: String,
}

fn trim_num(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

pub fn format_shutter(t: f64) -> String {
    if t <= 0.0 {
        return String::new();
    }
    if t >= 0.3 {
        return format!("{}s", trim_num(t, 1));
    }
    format!("1/{}s", (1.0 / t).round() as u64)
}

/// "NIKON CORPORATION" + "NIKON Z 8" → "NIKON Z 8"; "SONY" + "ILCE-7RM5" → "SONY ILCE-7RM5".
pub fn camera_name(make: &str, model: &str) -> String {
    let make = make.trim();
    let model = model.trim();
    let short = make
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_end_matches(',');
    if model.is_empty() {
        return make.to_string();
    }
    if short.is_empty() || model.to_lowercase().starts_with(&short.to_lowercase()) {
        return model.to_string();
    }
    format!("{short} {model}")
}

impl Fields {
    pub fn from_meta(m: &ExportPhotoMeta, opts: &FrameOptions) -> Fields {
        let hidden = |k: &str| opts.hide.iter().any(|h| h == k);
        let pick = |k: &str, v: String| if hidden(k) { String::new() } else { v };
        let make = pick("make", m.make.clone().unwrap_or_default());
        let model = pick("model", m.model.clone().unwrap_or_default());
        let focal = pick("focal", m.focal_length_mm.filter(|v| *v > 0.0).map(|v| format!("{}mm", trim_num(v, 1))).unwrap_or_default());
        let aperture = pick("aperture", m.f_number.filter(|v| *v > 0.0).map(|v| format!("f/{}", trim_num(v, 1))).unwrap_or_default());
        let shutter = pick("shutter", m.exposure_time_s.map(format_shutter).unwrap_or_default());
        let iso = pick("iso", m.iso.filter(|v| *v > 0).map(|v| format!("ISO {v}")).unwrap_or_default());
        let date = pick(
            "date",
            m.capture_time
                .as_deref()
                .and_then(|t| t.get(0..10))
                .map(|d| d.replace('-', "."))
                .unwrap_or_default(),
        );
        let params = [&focal, &aperture, &shutter, &iso].iter().filter(|s| !s.is_empty()).map(|s| s.as_str()).collect::<Vec<_>>().join("  ");
        Fields {
            camera: camera_name(&make, &model),
            make,
            model,
            lens: pick("lens", m.lens.clone().unwrap_or_default()),
            focal,
            aperture,
            shutter,
            iso,
            params,
            date,
            signature: opts.signature.trim().to_string(),
            title: m.title.clone().unwrap_or_default(),
        }
    }

    /// Example values for previews and template checks.
    pub fn sample() -> Fields {
        Fields::sample_with(&FrameOptions::default())
    }

    pub fn sample_with(opts: &FrameOptions) -> Fields {
        let meta = ExportPhotoMeta {
            local_id: 0,
            file_name: "LRT_0001.jpg".into(),
            capture_time: Some("2026-12-18T10:30:00".into()),
            make: Some("SONY".into()),
            model: Some("ILCE-7RM5".into()),
            lens: Some("FE 35mm F1.4 GM".into()),
            focal_length_mm: Some(35.0),
            f_number: Some(1.4),
            exposure_time_s: Some(1.0 / 250.0),
            iso: Some(200),
            rating: None,
            title: None,
        };
        Fields::from_meta(&meta, opts)
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

/// Pixel geometry of a framed picture.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    /// Pixels per unit.
    pub scale: f64,
    pub width: u32,
    pub height: u32,
    pub photo_x: u32,
    pub photo_y: u32,
    pub photo_w: u32,
    pub photo_h: u32,
}

impl Layout {
    pub fn new(t: &FrameTemplate, pw: u32, ph: u32) -> Layout {
        let scale = pw.max(ph) as f64 / 1000.0;
        let px = |u: f64| (u * scale).round() as u32;
        let [top, right, bottom, left] = t.pad;
        Layout {
            scale,
            width: pw + px(left) + px(right),
            height: ph + px(top) + px(bottom),
            photo_x: px(left),
            photo_y: px(top),
            photo_w: pw,
            photo_h: ph,
        }
    }

    /// Size of the framed picture for a photo of this size, as a ratio.
    pub fn growth(t: &FrameTemplate, pw: u32, ph: u32) -> (f64, f64) {
        let l = Layout::new(t, pw, ph);
        (l.width as f64 / pw as f64, l.height as f64 / ph as f64)
    }

    fn fill(&self, svg: &str, f: &Fields) -> String {
        let u = |px: u32| trim_num(px as f64 / self.scale, 3);
        let vw = self.width as f64 / self.scale;
        let vh = self.height as f64 / self.scale;
        let sig_or = |other: &str| if f.signature.is_empty() { other.to_string() } else { f.signature.clone() };
        let pairs: [(&str, String); 26] = [
            ("{{W}}", self.width.to_string()),
            ("{{H}}", self.height.to_string()),
            ("{{VW}}", trim_num(vw, 3)),
            ("{{VH}}", trim_num(vh, 3)),
            ("{{PX}}", u(self.photo_x)),
            ("{{PY}}", u(self.photo_y)),
            ("{{PW}}", u(self.photo_w)),
            ("{{PH}}", u(self.photo_h)),
            ("{{PR}}", u(self.photo_x + self.photo_w)),
            ("{{PB}}", u(self.photo_y + self.photo_h)),
            ("{{CX}}", trim_num(vw / 2.0, 3)),
            ("{{CY}}", trim_num(vh / 2.0, 3)),
            ("{{camera}}", xml_escape(&f.camera)),
            ("{{make}}", xml_escape(&f.make)),
            ("{{model}}", xml_escape(&f.model)),
            ("{{lens}}", xml_escape(&f.lens)),
            ("{{focal}}", xml_escape(&f.focal)),
            ("{{aperture}}", xml_escape(&f.aperture)),
            ("{{shutter}}", xml_escape(&f.shutter)),
            ("{{iso}}", xml_escape(&f.iso)),
            ("{{params}}", xml_escape(&f.params)),
            ("{{date}}", xml_escape(&f.date)),
            ("{{signature}}", xml_escape(&f.signature)),
            ("{{title}}", xml_escape(&f.title)),
            ("{{sig_or_date}}", xml_escape(&sig_or(&f.date))),
            ("{{sig_or_camera}}", xml_escape(&sig_or(&f.camera))),
        ];
        let mut out = svg.to_string();
        for (k, v) in pairs {
            out = out.replace(k, &v);
        }
        out
    }
}

/// Draw `photo` inside the template. Text is rendered at the final pixel
/// size, so it stays sharp.
pub fn render(t: &FrameTemplate, photo: &Rgb, f: &Fields) -> Result<Rgb, FrameError> {
    let l = Layout::new(t, photo.w, photo.h);
    if (l.width as u64) * (l.height as u64) > 200_000_000 {
        return Err(FrameError::TooLarge);
    }
    let tree = t.tree(&l, f)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(l.width, l.height).ok_or(FrameError::TooLarge)?;
    let size = tree.size();
    let sx = l.width as f32 / size.width();
    let sy = l.height as f32 / size.height();
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(sx, sy), &mut pixmap.as_mut());
    // Premultiplied RGBA over white → RGB.
    let mut px = Vec::with_capacity((l.width * l.height * 3) as usize);
    for c in pixmap.data().as_chunks::<4>().0 {
        let under = 255 - c[3];
        px.extend_from_slice(&[c[0].saturating_add(under), c[1].saturating_add(under), c[2].saturating_add(under)]);
    }
    let mut out = Rgb { w: l.width, h: l.height, px };
    paste(&mut out, photo, l.photo_x, l.photo_y);
    Ok(out)
}

/// Built-in templates plus the user's own in `~/.lighterroom/frames`.
pub struct FrameLibrary {
    user_dir: PathBuf,
}

impl FrameLibrary {
    pub fn new(user_dir: PathBuf) -> FrameLibrary {
        FrameLibrary { user_dir }
    }

    pub fn list(&self) -> Vec<FrameTemplate> {
        let mut out: Vec<FrameTemplate> = BUILTIN
            .iter()
            .filter_map(|(id, svg)| FrameTemplate::parse(id, svg, true).ok())
            .collect();
        if let Ok(rd) = std::fs::read_dir(&self.user_dir) {
            let mut user: Vec<FrameTemplate> = rd
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("svg")))
                .filter_map(|e| {
                    let stem = e.path().file_stem()?.to_string_lossy().to_string();
                    let svg = std::fs::read_to_string(e.path()).ok()?;
                    FrameTemplate::parse(&format!("user:{stem}"), &svg, false).ok()
                })
                .collect();
            user.sort_by(|a, b| a.id.cmp(&b.id));
            out.extend(user);
        }
        out
    }

    pub fn get(&self, id: &str) -> Result<FrameTemplate, FrameError> {
        if let Some((_, svg)) = BUILTIN.iter().find(|(b, _)| *b == id) {
            return FrameTemplate::parse(id, svg, true);
        }
        let stem = id.strip_prefix("user:").ok_or_else(|| FrameError::Unknown(id.to_string()))?;
        if stem.contains(['/', '\\']) || stem.starts_with('.') {
            return Err(FrameError::Unknown(id.to_string()));
        }
        let svg = std::fs::read_to_string(self.user_dir.join(format!("{stem}.svg"))).map_err(|_| FrameError::Unknown(id.to_string()))?;
        FrameTemplate::parse(id, &svg, false)
    }

    /// Check an external `.svg` and copy it into the user folder.
    pub fn import(&self, path: &Path) -> Result<FrameTemplate, FrameError> {
        let svg = std::fs::read_to_string(path).map_err(|e| FrameError::Io(e.to_string()))?;
        if svg.len() > 1 << 20 {
            return Err(FrameError::Svg("larger than 1 MB".into()));
        }
        let stem: String = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
            .collect();
        let stem = if stem.is_empty() { "template".to_string() } else { stem };
        let t = FrameTemplate::parse(&format!("user:{stem}"), &svg, false)?;
        std::fs::create_dir_all(&self.user_dir).map_err(|e| FrameError::Io(e.to_string()))?;
        std::fs::write(self.user_dir.join(format!("{stem}.svg")), svg).map_err(|e| FrameError::Io(e.to_string()))?;
        Ok(t)
    }
}

#[cfg(test)]
mod tests {
    use super::super::image::testutil::noisy;
    use super::*;

    #[test]
    fn formats_exif_fields() {
        assert_eq!(format_shutter(1.0 / 250.0), "1/250s");
        assert_eq!(format_shutter(1.0 / 8000.0), "1/8000s");
        assert_eq!(format_shutter(2.5), "2.5s");
        assert_eq!(format_shutter(1.0), "1s");
        assert_eq!(camera_name("NIKON CORPORATION", "NIKON Z 8"), "NIKON Z 8");
        assert_eq!(camera_name("SONY", "ILCE-7RM5"), "SONY ILCE-7RM5");
        assert_eq!(camera_name("Canon", "Canon EOS R5"), "Canon EOS R5");
        assert_eq!(camera_name("FUJIFILM", "X-T5"), "FUJIFILM X-T5");
        let f = Fields::sample();
        assert_eq!(f.params, "35mm  f/1.4  1/250s  ISO 200");
        assert_eq!(f.date, "2026.12.18");
    }

    #[test]
    fn hidden_fields_and_escaping() {
        let meta = ExportPhotoMeta { model: Some("A<B & \"C\"".into()), iso: Some(100), f_number: Some(8.0), ..Default::default() };
        let opts = FrameOptions { signature: "© Me".into(), hide: vec!["iso".into()] };
        let f = Fields::from_meta(&meta, &opts);
        assert_eq!(f.params, "f/8");
        assert_eq!(f.signature, "© Me");
        assert_eq!(xml_escape(&f.model), "A&lt;B &amp; &quot;C&quot;");
    }

    #[test]
    fn builtins_parse_and_render_with_photo_on_top() {
        let lib = FrameLibrary::new(PathBuf::from("/nonexistent"));
        let list = lib.list();
        assert_eq!(list.len(), 3);
        let photo = noisy(600, 400);
        for t in list {
            let out = render(&t, &photo, &Fields::sample()).unwrap();
            let l = Layout::new(&t, 600, 400);
            assert_eq!((out.w, out.h), (l.width, l.height), "{}", t.id);
            assert!(out.h > 400 + 40, "{} has a bottom bar", t.id);
            let at = |x: u32, y: u32| {
                let i = ((y * out.w + x) * 3) as usize;
                [out.px[i], out.px[i + 1], out.px[i + 2]]
            };
            let i = 0;
            assert_eq!(at(l.photo_x, l.photo_y), [photo.px[i], photo.px[i + 1], photo.px[i + 2]]);
        }
    }

    #[test]
    fn rejects_templates_without_padding() {
        assert_eq!(FrameTemplate::parse("x", "<svg xmlns=\"http://www.w3.org/2000/svg\"/>", false).unwrap_err(), FrameError::NoPad);
        let bad = "<svg data-lr-pad=\"1 2 3 4\" width=\"{{W}}\"><unclosed";
        assert!(matches!(FrameTemplate::parse("x", bad, false), Err(FrameError::Svg(_))));
    }

    #[test]
    fn import_copies_into_user_folder() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("My Frame.svg");
        std::fs::write(&src, BUILTIN[0].1).unwrap();
        let lib = FrameLibrary::new(dir.path().join("frames"));
        let t = lib.import(&src).unwrap();
        assert_eq!(t.id, "user:My-Frame");
        assert!(lib.get("user:My-Frame").is_ok());
        assert_eq!(lib.list().len(), 4);
        assert!(lib.get("user:../etc").is_err());
    }
}

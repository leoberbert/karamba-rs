//! PNG / JPEG decoding into premultiplied tiny-skia pixmaps, cached per theme.

use std::collections::HashMap;
use std::rc::Rc;

use tiny_skia::{IntSize, Pixmap};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::theme::Source;

pub fn decode(bytes: &[u8]) -> Option<Pixmap> {
    if bytes.starts_with(b"\x89PNG") {
        return Pixmap::decode_png(bytes).ok();
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut dec = JpegDecoder::new_with_options(std::io::Cursor::new(bytes), opts);
        let rgba = dec.decode().ok()?;
        let (w, h) = dec.dimensions()?;
        // JPEG has no alpha, so RGBA is already premultiplied.
        return Pixmap::from_vec(rgba, IntSize::from_wh(w as u32, h as u32)?);
    }
    None
}

/// High-quality resize, done once for images drawn at a fixed size.
pub fn resized(src: &Pixmap, w: u32, h: u32) -> Option<Pixmap> {
    let mut out = Pixmap::new(w, h)?;
    let paint = tiny_skia::PixmapPaint {
        quality: tiny_skia::FilterQuality::Bicubic,
        ..tiny_skia::PixmapPaint::default()
    };
    let t = tiny_skia::Transform::from_scale(
        w as f32 / src.width() as f32,
        h as f32 / src.height() as f32,
    );
    out.draw_pixmap(0, 0, src.as_ref(), &paint, t, None);
    Some(out)
}

/// Image path of an `ICON=` meter: `icon:<size>:<name>`.
pub const ICON_PREFIX: &str = "icon:";

#[derive(Default)]
pub struct ImageCache {
    images: HashMap<String, Option<Rc<Pixmap>>>,
    /// Icon theme lookup, built on the first `ICON=` image.
    icons: Option<crate::icons::Icons>,
}

impl ImageCache {
    /// Loads `path` (theme-relative unless absolute); failures are reported once.
    pub fn get(&mut self, source: &Source, path: &str) -> Option<Rc<Pixmap>> {
        if path.is_empty() {
            return None;
        }
        let icons = &mut self.icons;
        self.images
            .entry(path.to_string())
            .or_insert_with(|| {
                let img = match path
                    .strip_prefix(ICON_PREFIX)
                    .and_then(|s| s.split_once(':'))
                    .and_then(|(size, name)| Some((size.parse::<u32>().ok()?, name)))
                {
                    Some((size, name)) => icons
                        .get_or_insert_with(crate::icons::Icons::new)
                        .load(name, size)
                        .map(|p| {
                            if (p.width(), p.height()) == (size, size) {
                                p
                            } else {
                                resized(&p, size, size).unwrap_or(p)
                            }
                        }),
                    None => source.read(path).and_then(|b| decode(&b)),
                }
                .map(Rc::new);
                if img.is_none() {
                    eprintln!("karamba-rs: cannot load image {path} (PNG and JPEG are supported)");
                }
                img
            })
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_png_and_rejects_garbage() {
        let mut pm = Pixmap::new(3, 2).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(10, 20, 30, 255));
        let png = pm.encode_png().unwrap();
        let back = decode(&png).unwrap();
        assert_eq!((back.width(), back.height()), (3, 2));
        assert_eq!(&back.data()[..4], &[10, 20, 30, 255]);
        assert!(decode(b"GIF89a").is_none());
    }
}

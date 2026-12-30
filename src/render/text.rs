//! Text rasterization with ab_glyph (outlines parsed lazily, so a font costs about
//! its file size in memory). Families are resolved once with `fc-match`, giving names
//! like "Helvetica" the same substitutes Qt got through fontconfig.

use std::collections::HashMap;
use std::process::Command;
use std::rc::Rc;

use ab_glyph::{Font, FontVec, GlyphId, PxScale, point};
use tiny_skia::Pixmap;

use crate::theme::Color;

/// Qt's default tab stop (QTextOption) in pixels.
const TAB_STOP: f32 = 80.0;
const GLYPH_CACHE_LIMIT: usize = 2048;

#[derive(Clone)]
pub struct FontRef {
    id: usize,
    font: Rc<FontVec>,
}

impl FontRef {
    /// Unscaled units to pixels for a font whose em is `px` pixels (`QFont::setPixelSize`).
    fn units(&self, px: f32) -> f32 {
        px / self.font.units_per_em().unwrap_or(1000.0)
    }
}

/// Coverage bitmap positioned relative to the pen on the baseline.
struct Glyph {
    left: i32,
    top: i32,
    w: usize,
    h: usize,
    coverage: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClipRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

#[derive(Default)]
pub struct TextRenderer {
    families: HashMap<(String, bool), Option<FontRef>>,
    files: HashMap<(String, u32), Option<FontRef>>,
    glyphs: HashMap<(usize, GlyphId, u32), Rc<Glyph>>,
}

fn fc_match(family: &str, mono: bool) -> Option<(String, u32)> {
    let pattern = if mono {
        format!("{family}:spacing=mono")
    } else {
        family.to_string()
    };
    let out = Command::new("fc-match")
        .args(["-f", "%{file}\n%{index}", &pattern])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let mut it = text.lines();
    let file = it.next()?.trim().to_string();
    let index = it.next().and_then(|i| i.trim().parse().ok()).unwrap_or(0);
    (!file.is_empty()).then_some((file, index))
}

const FALLBACK_FONTS: &[&str] = &[
    "/usr/share/fonts/TTF/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
];

impl TextRenderer {
    pub fn font(&mut self, family: &str, mono: bool) -> Option<FontRef> {
        let key = (family.to_string(), mono);
        if let Some(f) = self.families.get(&key) {
            return f.clone();
        }
        let candidates = fc_match(family, mono)
            .into_iter()
            .chain(FALLBACK_FONTS.iter().map(|p| (p.to_string(), 0)));
        let mut found = None;
        for (file, index) in candidates {
            if let Some(f) = self.load_file(&file, index) {
                found = Some(f);
                break;
            }
        }
        if found.is_none() {
            eprintln!("karamba-rs: no usable font for \"{family}\"; text will not be drawn");
        }
        self.families.insert(key, found.clone());
        found
    }

    fn load_file(&mut self, file: &str, index: u32) -> Option<FontRef> {
        let key = (file.to_string(), index);
        if let Some(f) = self.files.get(&key) {
            return f.clone();
        }
        let id = self.files.len();
        let font = std::fs::read(file)
            .ok()
            .and_then(|data| FontVec::try_from_vec_and_index(data, index).ok())
            .map(|f| FontRef {
                id,
                font: Rc::new(f),
            });
        self.files.insert(key, font.clone());
        font
    }

    /// (ascent, line height) in pixels, rounded like QFontMetrics.
    pub fn line_metrics(&self, f: &FontRef, px: f32) -> (i32, i32) {
        let u = f.units(px);
        let ascent = (f.font.ascent_unscaled() * u).round() as i32;
        let descent = (-f.font.descent_unscaled() * u).round() as i32;
        (ascent, ascent + descent)
    }

    /// Pen position of each glyph, with kerning and tab expansion; returns the advance.
    fn layout(&self, f: &FontRef, px: f32, text: &str, mut each: impl FnMut(GlyphId, f32)) -> f32 {
        let u = f.units(px);
        let mut x = 0.0f32;
        let mut prev: Option<GlyphId> = None;
        for ch in text.chars() {
            if ch == '\t' {
                x = ((x / TAB_STOP).floor() + 1.0) * TAB_STOP;
                prev = None;
                continue;
            }
            let id = f.font.glyph_id(ch);
            if let Some(p) = prev {
                x += f.font.kern_unscaled(p, id) * u;
            }
            if !ch.is_whitespace() {
                each(id, x);
            }
            x += f.font.h_advance_unscaled(id) * u;
            prev = Some(id);
        }
        x
    }

    pub fn width(&self, f: &FontRef, px: f32, text: &str) -> i32 {
        self.layout(f, px, text, |_, _| {}).ceil() as i32
    }

    fn glyph(&mut self, f: &FontRef, id: GlyphId, px: f32) -> Rc<Glyph> {
        if self.glyphs.len() > GLYPH_CACHE_LIMIT {
            self.glyphs.clear();
        }
        self.glyphs
            .entry((f.id, id, px.to_bits()))
            .or_insert_with(|| {
                // PxScale is relative to ascent - descent; convert from the em size.
                let scale = PxScale::from(f.font.height_unscaled() * f.units(px));
                let Some(outline) = f
                    .font
                    .outline_glyph(id.with_scale_and_position(scale, point(0.0, 0.0)))
                else {
                    return Rc::new(Glyph {
                        left: 0,
                        top: 0,
                        w: 0,
                        h: 0,
                        coverage: Vec::new(),
                    });
                };
                let b = outline.px_bounds();
                let (w, h) = (b.width() as usize, b.height() as usize);
                let mut coverage = vec![0u8; w * h];
                outline.draw(|x, y, c| {
                    if let Some(p) = coverage.get_mut(y as usize * w + x as usize) {
                        *p = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                    }
                });
                Rc::new(Glyph {
                    left: b.min.x as i32,
                    top: b.min.y as i32,
                    w,
                    h,
                    coverage,
                })
            })
            .clone()
    }

    /// Draws one line with its top-left at (x, top), clipped to `clip`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        pm: &mut Pixmap,
        f: &FontRef,
        px: f32,
        text: &str,
        x: i32,
        top: i32,
        color: Color,
        clip: ClipRect,
    ) {
        let (ascent, _) = self.line_metrics(f, px);
        let baseline = top + ascent;
        let mut pens = Vec::with_capacity(text.len());
        self.layout(f, px, text, |id, pen| pens.push((id, pen)));
        for (id, pen) in pens {
            let g = self.glyph(f, id, px);
            let gx = x + pen.round() as i32 + g.left;
            blend_mask(pm, gx, baseline + g.top, g.w, g.h, &g.coverage, color, clip);
        }
    }
}

/// Source-over blend of `color` through an 8-bit coverage mask into premultiplied RGBA.
#[allow(clippy::too_many_arguments)]
pub fn blend_mask(
    pm: &mut Pixmap,
    x: i32,
    y: i32,
    w: usize,
    h: usize,
    cov: &[u8],
    color: Color,
    clip: ClipRect,
) {
    let (pw, ph) = (pm.width() as i32, pm.height() as i32);
    let x0 = x.max(clip.x0).max(0);
    let y0 = y.max(clip.y0).max(0);
    let x1 = (x + w as i32).min(clip.x1).min(pw);
    let y1 = (y + h as i32).min(clip.y1).min(ph);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let data = pm.data_mut();
    let ca = color.a as u32;
    for py in y0..y1 {
        let row = (py - y) as usize * w;
        for px in x0..x1 {
            let c = cov[row + (px - x) as usize] as u32;
            if c == 0 {
                continue;
            }
            let sa = c * ca / 255;
            let i = ((py * pw + px) * 4) as usize;
            let inv = 255 - sa;
            let d = &mut data[i..i + 4];
            d[0] = ((color.r as u32 * sa + d[0] as u32 * inv) / 255) as u8;
            d[1] = ((color.g as u32 * sa + d[1] as u32 * inv) / 255) as u8;
            d[2] = ((color.b as u32 * sa + d[2] as u32 * inv) / 255) as u8;
            d[3] = ((255 * sa + d[3] as u32 * inv) / 255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blend_respects_clip_and_alpha() {
        let mut pm = Pixmap::new(4, 1).unwrap();
        let clip = ClipRect {
            x0: 1,
            y0: 0,
            x1: 3,
            y1: 1,
        };
        blend_mask(
            &mut pm,
            0,
            0,
            4,
            1,
            &[255, 255, 128, 255],
            Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255,
            },
            clip,
        );
        let px: Vec<&[u8]> = pm.data().chunks(4).collect();
        assert_eq!(px[0], [0, 0, 0, 0]);
        assert_eq!(px[1], [255, 0, 0, 255]);
        assert_eq!(px[2], [128, 0, 0, 128]);
        assert_eq!(px[3], [0, 0, 0, 0]);
    }
}

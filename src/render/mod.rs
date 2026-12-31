//! Software rendering of a widget into a premultiplied RGBA pixmap.

pub mod image;
pub mod text;

use tiny_skia::{
    FillRule, FilterQuality, Paint, Path, PathBuilder, Pattern, Pixmap, PixmapPaint, Rect,
    SpreadMode, Stroke, Transform,
};

use crate::theme::{Align, Color};
use crate::widget::{Meter, Roll, State, Widget};
use crate::zoom::{Edge, RectF, ZoomRow};
use text::{ClipRect, TextRenderer};

const TOOLTIP_BG: Color = Color {
    r: 20,
    g: 20,
    b: 20,
    a: 190,
};
/// Padding around the label text and distance from the icon.
const TOOLTIP_PAD: (f32, f32) = (8.0, 3.0);
const TOOLTIP_GAP: f32 = 4.0;

fn sk_color(c: Color) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(c.r, c.g, c.b, c.a)
}

fn solid(c: Color, anti_alias: bool) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(sk_color(c));
    p.anti_alias = anti_alias;
    p
}

/// Draws every visible meter in creation order, offset by (ox, oy). The magnified row
/// is drawn where its first icon is, and its tooltip last, above everything.
pub fn draw_widget(w: &Widget, pm: &mut Pixmap, ox: i32, oy: i32, text: &mut TextRenderer) {
    let mut row_drawn = false;
    // Auto-hide: a small handle marks where the hidden dock is, the dock slides down.
    if let Some(d) = w.dock.as_ref().filter(|d| d.autohide && d.hide > 0.0) {
        let handle = crate::zoom::RectF {
            x: ox as f32 + w.window.w as f32 / 2.0 - 28.0,
            y: (oy + w.window.h) as f32 - 5.0,
            w: 56.0,
            h: 3.0,
        };
        let c = crate::theme::Color {
            r: 255,
            g: 255,
            b: 255,
            a: (150.0 * d.hide) as u8,
        };
        crate::menu::fill_round(pm, handle, 1.5, c);
    }
    let oy = oy + w.hide_offset();
    // The dock's panel/shelf, fading with "Transparent Dock".
    let (background, fade): (&[usize], f32) = w
        .dock
        .as_ref()
        .map_or((&[], 1.0), |d| (&d.background, d.opacity));
    // Hover highlights go under everything, like a Waybar module's background.
    for m in w.meters.iter().filter(|m| !m.hidden) {
        if let State::Click {
            hover: Some((c, radius)),
            lit: true,
            ..
        } = &m.state
        {
            let r = crate::zoom::RectF {
                x: (ox + m.x) as f32,
                y: (oy + m.y) as f32,
                w: m.w as f32,
                h: m.h as f32,
            };
            crate::menu::fill_round(pm, r, *radius as f32, *c);
        }
    }
    for (i, m) in w.meters.iter().enumerate().filter(|(_, m)| !m.hidden) {
        match &m.state {
            State::Image { img: Some(img), .. } if fade < 1.0 && background.contains(&i) => {
                if fade > 0.0 {
                    let paint = tiny_skia::PixmapPaint {
                        opacity: fade,
                        ..Default::default()
                    };
                    pm.draw_pixmap(
                        ox + m.x,
                        oy + m.y,
                        img.as_ref().as_ref(),
                        &paint,
                        Transform::identity(),
                        None,
                    );
                }
            }
            State::Text { lines, props, .. } => draw_text(m, lines, props, pm, ox, oy, text),
            State::Image { zoomed: true, .. } => {
                if let (Some(z), false) = (&w.zoom, row_drawn) {
                    draw_zoom_row(w, z, pm, ox, oy);
                    row_drawn = true;
                }
            }
            State::Image {
                roll:
                    Some(Roll {
                        img: Some(img),
                        x,
                        y,
                        active: true,
                    }),
                ..
            } => blit(pm, img, ox + x, oy + y),
            State::Image { img: Some(img), .. } => blit(pm, img, ox + m.x, oy + m.y),
            State::Image { img: None, .. } => {}
            State::Bar { .. } => draw_bar(m, pm, ox, oy),
            State::Graph { .. } => draw_graph(m, pm, ox, oy),
            State::Click { preview: true, .. } => {
                // QPainter::drawRect with the default 1 px black pen covers w+1 x h+1 pixels.
                let Some(r) = Rect::from_xywh(
                    (ox + m.x) as f32 + 0.5,
                    (oy + m.y) as f32 + 0.5,
                    m.w as f32,
                    m.h as f32,
                ) else {
                    continue;
                };
                let path = PathBuilder::from_rect(r);
                pm.stroke_path(
                    &path,
                    &solid(Color::BLACK, false),
                    &Stroke::default(),
                    Transform::identity(),
                    None,
                );
            }
            State::Click { .. } => {}
        }
    }
    if let Some(z) = &w.zoom {
        draw_zoom_tooltip(w, z, pm, ox, oy, text);
    }
    if let Some((label, (px, py))) = w.visible_tip() {
        // Qt shows tooltips just below and right of the pointer, above it when they
        // would not fit.
        let (px, py, wh) = (px as f32, py as f32, w.window.h as f32);
        draw_bubble(w, label, pm, ox, oy, text, |_, bh| {
            let below = py + 20.0;
            (
                px + 2.0,
                if below + bh <= wh {
                    below
                } else {
                    py - TOOLTIP_GAP - bh
                },
            )
        });
    }
}

/// Icons at rest are copies scaled once; magnified ones are filtered bilinearly while
/// they move and bicubically in the frame where they settle.
fn draw_zoom_row(w: &Widget, z: &ZoomRow, pm: &mut Pixmap, ox: i32, oy: i32) {
    let quality = if z.animating() {
        FilterQuality::Bilinear
    } else {
        FilterQuality::Bicubic
    };
    for i in z.paint_order() {
        let item = &z.items()[i];
        let m = &w.meters[item.meter];
        let (false, State::Image { img: Some(img), .. }) = (m.hidden, &m.state) else {
            continue;
        };
        let r = z.rect(i);
        let r = RectF {
            x: r.x + ox as f32,
            y: r.y + oy as f32,
            ..r
        };
        match w.zoom_rest.get(i).and_then(Option::as_ref) {
            Some((src, copy)) if item.scale() == 1.0 && std::rc::Rc::ptr_eq(src, img) => {
                blit(pm, copy, r.x.round() as i32, r.y.round() as i32);
            }
            _ => draw_scaled(pm, img, r, quality),
        }
    }
}

/// Draws `img` stretched over `r`.
fn draw_scaled(pm: &mut Pixmap, img: &Pixmap, r: RectF, quality: FilterQuality) {
    let (sx, sy) = (r.w / img.width() as f32, r.h / img.height() as f32);
    let paint = PixmapPaint {
        quality,
        ..PixmapPaint::default()
    };
    let t = Transform::from_row(sx, 0.0, 0.0, sy, r.x, r.y);
    pm.draw_pixmap(0, 0, img.as_ref(), &paint, t, None);
}

pub fn rounded_rect(r: RectF, radius: f32) -> Option<Path> {
    let k = radius.min(r.w / 2.0).min(r.h / 2.0);
    let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.w, r.y + r.h);
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + k, y0);
    pb.line_to(x1 - k, y0);
    pb.quad_to(x1, y0, x1, y0 + k);
    pb.line_to(x1, y1 - k);
    pb.quad_to(x1, y1, x1 - k, y1);
    pb.line_to(x0 + k, y1);
    pb.quad_to(x0, y1, x0, y1 - k);
    pb.line_to(x0, y0 + k);
    pb.quad_to(x0, y0, x0 + k, y0);
    pb.close();
    pb.finish()
}

/// Label of the icon under the pointer, beside its magnified image on the side away
/// from the screen edge.
fn draw_zoom_tooltip(
    w: &Widget,
    z: &ZoomRow,
    pm: &mut Pixmap,
    ox: i32,
    oy: i32,
    text: &mut TextRenderer,
) {
    let Some(i) = z.focused() else { return };
    let item = &z.items()[i];
    let Some(label) = item.tooltip.as_deref() else {
        return;
    };
    if item.scale() < 1.05 || w.meters[item.meter].hidden {
        return;
    }
    let icon = z.rect(i);
    let (cx, cy) = (icon.x + icon.w / 2.0, icon.y + icon.h / 2.0);
    draw_bubble(w, label, pm, ox, oy, text, |bw, bh| match z.edge() {
        Edge::Bottom => (cx - bw / 2.0, icon.y - TOOLTIP_GAP - bh),
        Edge::Top => (cx - bw / 2.0, icon.y + icon.h + TOOLTIP_GAP),
        Edge::Left => (icon.x + icon.w + TOOLTIP_GAP, cy - bh / 2.0),
        Edge::Right => (icon.x - TOOLTIP_GAP - bw, cy - bh / 2.0),
    });
}

/// Rounded label in the DEFAULTFONT at the position `place(width, height)` returns,
/// kept inside the widget (a surface cannot draw outside itself).
fn draw_bubble(
    w: &Widget,
    label: &str,
    pm: &mut Pixmap,
    ox: i32,
    oy: i32,
    text: &mut TextRenderer,
    place: impl FnOnce(f32, f32) -> (f32, f32),
) {
    let props = &w.default_text;
    let Some(font) = text.font(&props.font, props.fixed_pitch) else {
        return;
    };
    let px = if props.font_size > 0 {
        props.font_size as f32
    } else {
        12.0
    };
    let (_, line_h) = text.line_metrics(&font, px);
    let bw = text.width(&font, px, label) as f32 + 2.0 * TOOLTIP_PAD.0;
    let bh = line_h as f32 + 2.0 * TOOLTIP_PAD.1;
    let (x, y) = place(bw, bh);
    let (ww, wh) = (w.window.w as f32, w.window.h as f32);
    let x = x.min(ww - bw).max(0.0).round() + ox as f32;
    let y = y.min(wh - bh).max(0.0).round() + oy as f32;
    let bubble = RectF { x, y, w: bw, h: bh };
    if let Some(path) = rounded_rect(bubble, bh / 2.0) {
        pm.fill_path(
            &path,
            &solid(TOOLTIP_BG, true),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    let all = ClipRect {
        x0: i32::MIN,
        y0: i32::MIN,
        x1: i32::MAX,
        y1: i32::MAX,
    };
    text.draw(
        pm,
        &font,
        px,
        label,
        (x + TOOLTIP_PAD.0) as i32,
        (y + TOOLTIP_PAD.1) as i32,
        Color::WHITE,
        all,
    );
}

/// `TextLabel::paint`: lines stacked by line height, aligned inside the meter box.
/// Without W/H the box is the text extent and X is its left, right or center anchor.
fn draw_text(
    m: &Meter,
    lines: &[String],
    props: &crate::theme::TextProps,
    pm: &mut Pixmap,
    ox: i32,
    oy: i32,
    text: &mut TextRenderer,
) {
    if lines.iter().all(String::is_empty) {
        return;
    }
    let Some(font) = text.font(&props.font, props.fixed_pitch) else {
        return;
    };
    let px = if props.font_size > 0 {
        props.font_size as f32
    } else {
        12.0
    };
    let (_, line_h) = text.line_metrics(&font, px);
    let widths: Vec<i32> = lines.iter().map(|l| text.width(&font, px, l)).collect();
    let text_w = widths.iter().copied().max().unwrap_or(0);
    let sized = m.w > 0 && m.h > 0;
    let (box_x, box_w) = if sized {
        (m.x, m.w)
    } else {
        match props.align {
            Align::Left => (m.x, text_w),
            Align::Right => (m.x - text_w, text_w),
            Align::Center => (m.x - text_w / 2, text_w),
        }
    };
    let clip = |dx: i32| {
        if sized {
            ClipRect {
                x0: ox + m.x + dx,
                y0: oy + m.y + dx,
                x1: ox + m.x + m.w + dx,
                y1: oy + m.y + m.h + dx,
            }
        } else {
            ClipRect {
                x0: i32::MIN,
                y0: i32::MIN,
                x1: i32::MAX,
                y1: i32::MAX,
            }
        }
    };
    for (i, (line, &lw)) in lines.iter().zip(&widths).enumerate() {
        let dx = match props.align {
            Align::Left => 0,
            Align::Right => box_w - lw,
            Align::Center => (box_w - lw) / 2,
        };
        let x = ox + box_x + dx;
        let top = oy + m.y + i as i32 * line_h;
        let s = props.shadow;
        if s != 0 {
            text.draw(pm, &font, px, line, x + s, top + s, props.bg_color, clip(s));
        }
        text.draw(pm, &font, px, line, x, top, props.color, clip(0));
    }
}

/// `Bar::paint`: the image is tiled over the filled part (from the bottom when vertical).
fn draw_bar(m: &Meter, pm: &mut Pixmap, ox: i32, oy: i32) {
    let State::Bar {
        img,
        color,
        vertical,
        shown,
        ..
    } = &m.state
    else {
        return;
    };
    if *shown <= 0 {
        return;
    }
    let (x, y) = ((ox + m.x) as f32, (oy + m.y) as f32);
    let v = *shown as f32;
    let rect = if *vertical {
        Rect::from_xywh(x, y + m.h as f32 - v, m.w as f32, v)
    } else {
        Rect::from_xywh(x, y, v, m.h as f32)
    };
    let Some(rect) = rect else { return };
    let paint = match (img, color) {
        (Some(img), _) => {
            let origin = if *vertical {
                Transform::from_translate(x, y + m.h as f32 - img.height() as f32)
            } else {
                Transform::from_translate(x, y)
            };
            Paint {
                shader: Pattern::new(
                    Pixmap::as_ref(img),
                    SpreadMode::Repeat,
                    FilterQuality::Nearest,
                    1.0,
                    origin,
                ),
                anti_alias: false,
                ..Paint::default()
            }
        }
        (None, Some(c)) => solid(*c, false),
        (None, None) => return,
    };
    pm.fill_rect(rect, &paint, Transform::identity(), None);
}

/// `Graph::paint`: newest value first; scroll right draws it on the right edge.
fn draw_graph(m: &Meter, pm: &mut Pixmap, ox: i32, oy: i32) {
    let State::Graph {
        values,
        min,
        max,
        color,
        fill,
        plot_down,
        scroll_left,
        ..
    } = &m.state
    else {
        return;
    };
    let n = values.len().saturating_sub(1).max(1);
    let (w, h) = (m.w as f32, m.h as f32);
    let dir = if *plot_down { -1.0 } else { 1.0 };
    let (top, bottom) = if *plot_down { (h, 0.0) } else { (0.0, h) };
    let range = (*max - *min) as f32;
    let h_step = w / n as f32;
    let v_step = if range != 0.0 {
        -(h * dir / range)
    } else {
        0.0
    };
    let mut pts = Vec::with_capacity(values.len());
    for k in 0..values.len() {
        let i = if *scroll_left {
            k
        } else {
            values.len() - 1 - k
        };
        let raw = values[i];
        let v = if raw <= *min {
            bottom
        } else if raw >= *max {
            top
        } else {
            (raw - *min) as f32 * v_step + bottom
        };
        pts.push((h_step * k as f32, v));
    }
    let tf = Transform::from_translate((ox + m.x) as f32, (oy + m.y) as f32);
    if let Some(fc) = fill {
        let baseline = -(*min as f32) * v_step + bottom;
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].0, baseline);
        for &(x, y) in &pts {
            pb.line_to(x, y);
        }
        pb.line_to(pts[pts.len() - 1].0, baseline);
        pb.close();
        if let Some(path) = pb.finish() {
            pm.fill_path(&path, &solid(*fc, true), FillRule::Winding, tf, None);
        }
    }
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    for &(x, y) in &pts[1..] {
        pb.line_to(x, y);
    }
    if let Some(path) = pb.finish() {
        pm.stroke_path(&path, &solid(*color, true), &Stroke::default(), tf, None);
    }
}

/// Source-over copy of a premultiplied pixmap at an integer position. Much cheaper
/// than the generic pipeline (`draw_pixmap`) for the unscaled images themes use.
pub fn blit(dst: &mut Pixmap, src: &Pixmap, x: i32, y: i32) {
    let (dw, dh) = (dst.width() as i32, dst.height() as i32);
    let (sw, sh) = (src.width() as i32, src.height() as i32);
    let (x0, y0) = (x.max(0), y.max(0));
    let (x1, y1) = ((x + sw).min(dw), (y + sh).min(dh));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let s = src.data();
    let d = dst.data_mut();
    let row_len = ((x1 - x0) * 4) as usize;
    for py in y0..y1 {
        let si = (((py - y) * sw + (x0 - x)) * 4) as usize;
        let di = ((py * dw + x0) * 4) as usize;
        let (srow, drow) = (&s[si..si + row_len], &mut d[di..di + row_len]);
        for (sp, dp) in srow.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
            match sp[3] {
                0 => {}
                255 => dp.copy_from_slice(sp),
                a => {
                    let inv = 255 - a as u32;
                    for c in 0..4 {
                        dp[c] = (sp[c] as u32 + (dp[c] as u32 * inv + 127) / 255) as u8;
                    }
                }
            }
        }
    }
}

/// Copies premultiplied RGBA into a little-endian ARGB8888 (B, G, R, A) buffer.
pub fn to_argb8888(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blit_blends_and_clips() {
        let mut dst = Pixmap::new(3, 1).unwrap();
        dst.fill(tiny_skia::Color::from_rgba8(0, 0, 255, 255));
        let mut src = Pixmap::new(2, 1).unwrap();
        // premultiplied: opaque red, then 50% green
        src.data_mut()
            .copy_from_slice(&[255, 0, 0, 255, 0, 128, 0, 128]);
        blit(&mut dst, &src, 1, 0);
        blit(&mut dst, &src, -5, 0);
        let px: Vec<&[u8]> = dst.data().chunks(4).collect();
        assert_eq!(
            px,
            [
                &[0, 0, 255, 255][..],
                &[255, 0, 0, 255],
                &[0, 128, 127, 255]
            ]
        );
    }

    #[test]
    fn argb_swizzle() {
        let mut out = [0u8; 4];
        to_argb8888(&[1, 2, 3, 4], &mut out);
        assert_eq!(out, [3, 2, 1, 4]);
    }
}

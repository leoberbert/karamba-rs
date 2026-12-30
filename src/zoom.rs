//! Hover magnification for a row of IMAGE meters with `ZOOM=` (extension: SuperKaramba
//! docks did this from Python scripts). Port of Noctalia's dock magnification
//! (`src/shell/dock/dock_items.cpp`, MIT): squared-cosine falloff (wider than Noctalia's 1.5 item pitches, for a gentler wave),
//! neighbours pushed apart symmetrically and kept inside the row, and frame-rate
//! independent easing.

use std::f32::consts::FRAC_PI_2;

/// Fraction of the remaining distance covered per 60 Hz frame.
const LERP: f32 = 0.2;
const FRAME_MS: f32 = 1000.0 / 60.0;
/// Falloff radius, in item pitches.
const FALLOFF: f32 = 2.3;
const SCALE_EPS: f32 = 0.002;
const OFFSET_EPS: f32 = 0.25;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }

    fn union(self, o: RectF) -> RectF {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        RectF {
            x,
            y,
            w: (self.x + self.w).max(o.x + o.w) - x,
            h: (self.y + self.h).max(o.y + o.h) - y,
        }
    }

    /// Smallest integer rectangle covering this one.
    pub fn to_i32(self) -> (i32, i32, i32, i32) {
        let (x0, y0) = (self.x.floor() as i32, self.y.floor() as i32);
        let (x1, y1) = (
            (self.x + self.w).ceil() as i32,
            (self.y + self.h).ceil() as i32,
        );
        (x0, y0, x1 - x0, y1 - y0)
    }
}

/// Screen edge the icons stay attached to; they grow away from it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

pub struct Item {
    pub meter: usize,
    pub tooltip: Option<String>,
    rest: RectF,
    zoom: f32,
    scale: f32,
    offset: f32,
}

impl Item {
    pub fn new(meter: usize, rest: RectF, zoom: f32, tooltip: Option<String>) -> Self {
        Self {
            meter,
            tooltip,
            rest,
            zoom,
            scale: 1.0,
            offset: 0.0,
        }
    }

    pub fn rest(&self) -> RectF {
        self.rest
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }
}

pub struct ZoomRow {
    items: Vec<Item>,
    edge: Edge,
    /// Distance between neighbouring icon centres.
    pitch: f32,
    /// Widget size.
    size: (f32, f32),
    /// Pointer position along the row while hovering.
    pointer: Option<f32>,
}

/// `computeHoverMultiplier`: 1 outside the falloff radius, `zoom` under the pointer.
fn multiplier(pointer: f32, center: f32, pitch: f32, zoom: f32) -> f32 {
    if zoom <= 1.0 {
        return 1.0;
    }
    let reach = pitch * FALLOFF;
    let d = (pointer - center).abs();
    if d >= reach {
        return 1.0;
    }
    let c = (d / reach * FRAC_PI_2).cos();
    1.0 + (zoom - 1.0) * c * c
}

/// `computeSymmetricSpreadOffsets`: each neighbour pair moves apart by half of the
/// growth of both icons.
fn spread(sizes: &[f32], scales: &[f32]) -> Vec<f32> {
    let mut out = vec![0.0; scales.len()];
    for i in 1..scales.len() {
        let extra = (sizes[i - 1] * (scales[i - 1] - 1.0) + sizes[i] * (scales[i] - 1.0)) * 0.5;
        if extra > 0.0 {
            out[i - 1] -= extra * 0.5;
            out[i] += extra * 0.5;
        }
    }
    out
}

/// `clampSpreadOffsetsToBounds`: scales every offset down so no icon leaves the row.
fn clamp_spread(
    centers: &[f32],
    sizes: &[f32],
    scales: &[f32],
    bounds: (f32, f32),
    offsets: &mut [f32],
) {
    let mut factor: f32 = 1.0;
    for i in 0..offsets.len() {
        let half = sizes[i] * scales[i] * 0.5;
        let o = offsets[i];
        if o > 0.001 {
            let room = bounds.1 - (centers[i] + half);
            factor = if room <= 0.0 {
                0.0
            } else {
                factor.min(room / o)
            };
        } else if o < -0.001 {
            let room = bounds.0 - (centers[i] - half);
            factor = if room >= 0.0 {
                0.0
            } else {
                factor.min(room / o)
            };
        }
    }
    let factor = factor.clamp(0.0, 1.0);
    if factor < 1.0 {
        offsets.iter_mut().for_each(|o| *o *= factor);
    }
}

/// Moves `v` towards `target`, snapping within `eps`; returns whether it changed.
fn approach(v: &mut f32, target: f32, k: f32, eps: f32) -> bool {
    if (target - *v).abs() <= eps {
        let changed = *v != target;
        *v = target;
        changed
    } else {
        *v += (target - *v) * k;
        true
    }
}

impl ZoomRow {
    pub fn new(mut items: Vec<Item>, edge: Edge, size: (f32, f32)) -> Option<Self> {
        if items.is_empty() {
            return None;
        }
        let vertical = matches!(edge, Edge::Left | Edge::Right);
        let center = |r: &RectF| {
            if vertical {
                r.y + r.h * 0.5
            } else {
                r.x + r.w * 0.5
            }
        };
        items.sort_by(|a, b| center(&a.rest).total_cmp(&center(&b.rest)));
        let n = items.len();
        let pitch = if n > 1 {
            (center(&items[n - 1].rest) - center(&items[0].rest)) / (n - 1) as f32
        } else if vertical {
            items[0].rest.h
        } else {
            items[0].rest.w
        };
        Some(Self {
            items,
            edge,
            pitch: pitch.max(1.0),
            size,
            pointer: None,
        })
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    fn vertical(&self) -> bool {
        matches!(self.edge, Edge::Left | Edge::Right)
    }

    fn center(&self, r: &RectF) -> f32 {
        if self.vertical() {
            r.y + r.h * 0.5
        } else {
            r.x + r.w * 0.5
        }
    }

    fn main_size(&self, r: &RectF) -> f32 {
        if self.vertical() { r.h } else { r.w }
    }

    /// Rest bounding box of the icons.
    pub fn band(&self) -> RectF {
        self.items
            .iter()
            .map(|i| i.rest)
            .reduce(RectF::union)
            .unwrap_or_default()
    }

    /// Area the pointer may roam while hovering: the band grown by the room magnified
    /// icons take, along the whole widget.
    pub fn hover_band(&self) -> RectF {
        let b = self.band();
        let grow = self
            .items
            .iter()
            .map(|i| {
                let cross = if self.vertical() { i.rest.w } else { i.rest.h };
                cross * (i.zoom - 1.0).max(0.0)
            })
            .fold(0.0, f32::max);
        let (w, h) = self.size;
        match self.edge {
            Edge::Bottom => {
                let y = (b.y - grow).max(0.0);
                RectF {
                    x: 0.0,
                    y,
                    w,
                    h: b.y + b.h - y,
                }
            }
            Edge::Top => RectF {
                x: 0.0,
                y: b.y,
                w,
                h: (b.h + grow).min(h - b.y),
            },
            Edge::Right => {
                let x = (b.x - grow).max(0.0);
                RectF {
                    x,
                    y: 0.0,
                    w: b.x + b.w - x,
                    h,
                }
            }
            Edge::Left => RectF {
                x: b.x,
                y: 0.0,
                w: (b.w + grow).min(w - b.x),
                h,
            },
        }
    }

    pub fn hovering(&self) -> bool {
        self.pointer.is_some()
    }

    /// Area that must take pointer input now.
    pub fn input_band(&self) -> RectF {
        if self.hovering() {
            self.hover_band()
        } else {
            self.band()
        }
    }

    /// Pointer moved to (x, y) in widget coordinates, or left the widget (`None`).
    /// Returns whether hovering started or stopped.
    pub fn hover(&mut self, at: Option<(f32, f32)>) -> bool {
        let zone = self.input_band();
        let was = self.hovering();
        self.pointer = at
            .filter(|&(x, y)| zone.contains(x, y))
            .map(|(x, y)| if self.vertical() { y } else { x });
        was != self.hovering()
    }

    fn targets(&self) -> (Vec<f32>, Vec<f32>) {
        let Some(p) = self.pointer else {
            return (vec![1.0; self.items.len()], vec![0.0; self.items.len()]);
        };
        let centers: Vec<f32> = self.items.iter().map(|i| self.center(&i.rest)).collect();
        let sizes: Vec<f32> = self.items.iter().map(|i| self.main_size(&i.rest)).collect();
        let scales: Vec<f32> = self
            .items
            .iter()
            .zip(&centers)
            .map(|(i, &c)| multiplier(p, c, self.pitch, i.zoom))
            .collect();
        let mut offsets = spread(&sizes, &scales);
        let len = if self.vertical() {
            self.size.1
        } else {
            self.size.0
        };
        clamp_spread(&centers, &sizes, &scales, (0.0, len), &mut offsets);
        (scales, offsets)
    }

    pub fn animating(&self) -> bool {
        let (scales, offsets) = self.targets();
        self.items
            .iter()
            .zip(scales.iter().zip(&offsets))
            .any(|(i, (&s, &o))| i.scale != s || i.offset != o)
    }

    /// Eases towards the current targets; returns whether anything moved.
    pub fn advance(&mut self, elapsed_ms: f32) -> bool {
        let (scales, offsets) = self.targets();
        let k = 1.0 - (1.0 - LERP).powf(elapsed_ms.clamp(1.0, 50.0) / FRAME_MS);
        let mut moved = false;
        for (i, (s, o)) in self.items.iter_mut().zip(scales.into_iter().zip(offsets)) {
            moved |= approach(&mut i.scale, s, k, SCALE_EPS);
            moved |= approach(&mut i.offset, o, k, OFFSET_EPS);
        }
        moved
    }

    /// Jumps to the targets (headless snapshots).
    pub fn settle(&mut self) {
        let (scales, offsets) = self.targets();
        for (i, (s, o)) in self.items.iter_mut().zip(scales.into_iter().zip(offsets)) {
            (i.scale, i.offset) = (s, o);
        }
    }

    /// Where item `i` is drawn now: scaled, shifted along the row, attached to the edge.
    pub fn rect(&self, i: usize) -> RectF {
        let it = &self.items[i];
        let r = it.rest;
        let (w, h) = (r.w * it.scale, r.h * it.scale);
        let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
        match self.edge {
            Edge::Bottom => RectF {
                x: cx + it.offset - w * 0.5,
                y: r.y + r.h - h,
                w,
                h,
            },
            Edge::Top => RectF {
                x: cx + it.offset - w * 0.5,
                y: r.y,
                w,
                h,
            },
            Edge::Left => RectF {
                x: r.x,
                y: cy + it.offset - h * 0.5,
                w,
                h,
            },
            Edge::Right => RectF {
                x: r.x + r.w - w,
                y: cy + it.offset - h * 0.5,
                w,
                h,
            },
        }
    }

    pub fn contains(&self, i: usize, x: f32, y: f32) -> bool {
        self.rect(i).contains(x, y)
    }

    /// Smaller icons first, so magnified ones overlap their neighbours.
    pub fn paint_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.items.len()).collect();
        order.sort_by(|&a, &b| self.items[a].scale.total_cmp(&self.items[b].scale));
        order
    }

    /// Icon closest to the pointer while hovering.
    pub fn focused(&self) -> Option<usize> {
        let p = self.pointer?;
        (0..self.items.len()).min_by(|&a, &b| {
            let da = (self.center(&self.items[a].rest) - p).abs();
            let db = (self.center(&self.items[b].rest) - p).abs();
            da.total_cmp(&db)
        })
    }

    pub fn edge(&self) -> Edge {
        self.edge
    }

    /// Depth from the anchored edge to the far side of the icons at rest: what a dock
    /// reserves on screen, leaving the room above for magnified icons.
    pub fn reserve(&self) -> i32 {
        let b = self.band();
        let (w, h) = self.size;
        let depth = match self.edge {
            Edge::Bottom => h - b.y,
            Edge::Top => b.y + b.h,
            Edge::Left => b.x + b.w,
            Edge::Right => w - b.x,
        };
        depth.ceil() as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Five 64 px icons, 76 px apart, on a 400x130 widget with 58 px of headroom.
    fn row() -> ZoomRow {
        let items = (0..5)
            .map(|i| {
                let rest = RectF {
                    x: 10.0 + 76.0 * i as f32,
                    y: 62.0,
                    w: 64.0,
                    h: 64.0,
                };
                Item::new(i, rest, 1.8, None)
            })
            .collect();
        ZoomRow::new(items, Edge::Bottom, (400.0, 130.0)).unwrap()
    }

    #[test]
    fn falloff_peaks_under_pointer_and_fades_within_reach() {
        assert_eq!(multiplier(100.0, 100.0, 76.0, 1.8), 1.8);
        let reach = 76.0 * FALLOFF;
        let half = multiplier(100.0 + reach / 2.0, 100.0, 76.0, 1.8);
        assert!((half - 1.4).abs() < 1e-3, "{half}");
        assert_eq!(multiplier(100.0 + reach, 100.0, 76.0, 1.8), 1.0);
        assert_eq!(multiplier(100.0, 100.0, 76.0, 0.5), 1.0);
    }

    #[test]
    fn neighbours_move_apart_and_stay_inside_the_row() {
        let o = spread(&[64.0; 3], &[1.0, 1.8, 1.0]);
        assert!(
            (o[0] + 12.8).abs() < 1e-4 && o[1] == 0.0 && (o[2] - 12.8).abs() < 1e-4,
            "{o:?}"
        );
        // The right icon has only 10 px of room: every offset shrinks by the same factor.
        let mut o = vec![-20.0, 0.0, 20.0];
        clamp_spread(
            &[100.0, 200.0, 258.0],
            &[64.0; 3],
            &[1.0; 3],
            (0.0, 300.0),
            &mut o,
        );
        assert_eq!(o, vec![-10.0, 0.0, 10.0]);
    }

    fn close(a: RectF, b: RectF) -> bool {
        [a.x - b.x, a.y - b.y, a.w - b.w, a.h - b.h]
            .iter()
            .all(|d| d.abs() < 1e-3)
    }

    #[test]
    fn hover_magnifies_eases_and_settles_back() {
        let mut r = row();
        assert_eq!(
            r.band(),
            RectF {
                x: 10.0,
                y: 62.0,
                w: 368.0,
                h: 64.0
            }
        );
        // Above the icons is not part of the row until hovering starts.
        assert!(!r.hover(Some((194.0, 20.0))));
        assert!(r.hover(Some((194.0, 100.0))));
        let band = r.input_band();
        assert!(
            close(
                band,
                RectF {
                    x: 0.0,
                    y: 10.8,
                    w: 400.0,
                    h: 115.2
                }
            ),
            "{band:?}"
        );
        assert_eq!(r.focused(), Some(2));
        assert!(r.animating());
        r.advance(FRAME_MS);
        let s = r.items[2].scale;
        assert!((s - (1.0 + 0.8 * LERP)).abs() < 1e-4, "{s}");
        for _ in 0..60 {
            r.advance(FRAME_MS);
        }
        assert!(!r.animating());
        let mid = r.rect(2);
        // Attached to the bottom edge, centred on its rest position.
        let expected = RectF {
            x: 194.0 - 57.6,
            y: 126.0 - 115.2,
            w: 115.2,
            h: 115.2,
        };
        assert!(close(mid, expected), "{mid:?}");
        assert!(r.rect(1).x < r.items[1].rest.x);
        assert_eq!(r.paint_order().last(), Some(&2));
        // The magnified icon still fits above the band.
        assert!(r.contains(2, 194.0, 12.0));

        assert!(r.hover(None));
        r.settle();
        assert_eq!(r.rect(2), r.items[2].rest);
        assert_eq!(r.reserve(), 68);
    }
}

//! Window position and `_NET_WM_STRUT_PARTIAL` for the X11 backend, from the KARAMBA line,
//! following `Karamba::parseConfig` (RIGHT/BOTTOM/…BAR moves and `KWindowSystem::setStrut`).

use crate::theme::WindowCfg;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    /// Top-left corner in root coordinates.
    pub x: i32,
    pub y: i32,
    /// left, right, top, bottom, then the start/end pairs of each edge, in that order.
    pub strut: Option<[u32; 12]>,
}

/// `mon` is the monitor the widget lives on, `root` the size of the whole X screen (struts
/// count from its edges), `saved` a monitor-relative position from a previous drag and
/// `reserve` the depth a bar keeps free for itself (`Widget::reserve`).
pub fn geometry(
    cfg: &WindowCfg,
    mon: Rect,
    root: (i32, i32),
    saved: Option<(i32, i32)>,
    reserve: i32,
) -> Geometry {
    let (w, h) = (cfg.w, cfg.h);
    let along_x = if cfg.center {
        mon.x + (mon.w - w) / 2
    } else {
        mon.x + cfg.x
    };
    let along_y = if cfg.center {
        mon.y + (mon.h - h) / 2
    } else {
        mon.y + cfg.y
    };
    let span = |start: i32, len: i32| [start.max(0) as u32, (start + len - 1).max(0) as u32];
    let bar = |x, y, edge: usize, depth: i32, range: [u32; 2]| {
        let mut strut = [0; 12];
        strut[edge] = depth.max(0) as u32;
        strut[4 + edge * 2] = range[0];
        strut[5 + edge * 2] = range[1];
        Geometry {
            x,
            y,
            strut: Some(strut),
        }
    };
    if cfg.topbar {
        return bar(along_x, mon.y, 2, mon.y + reserve, span(mon.x, mon.w));
    }
    if cfg.bottombar {
        let depth = root.1 - (mon.y + mon.h) + reserve;
        return bar(along_x, mon.y + mon.h - h, 3, depth, span(mon.x, mon.w));
    }
    if cfg.leftbar {
        return bar(mon.x, along_y, 0, mon.x + reserve, span(mon.y, mon.h));
    }
    if cfg.rightbar {
        let depth = root.0 - (mon.x + mon.w) + reserve;
        return bar(mon.x + mon.w - w, along_y, 1, depth, span(mon.y, mon.h));
    }
    if let Some((x, y)) = saved {
        return Geometry {
            x: mon.x + x,
            y: mon.y + y,
            strut: None,
        };
    }
    let x = if cfg.center {
        along_x
    } else if cfg.right {
        mon.x + mon.w - w
    } else if cfg.left {
        mon.x
    } else {
        mon.x + cfg.x
    };
    let y = if cfg.bottom {
        mon.y + mon.h - h
    } else if cfg.top {
        mon.y
    } else {
        mon.y + cfg.y
    };
    Geometry { x, y, strut: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    };

    fn cfg(f: impl FnOnce(&mut WindowCfg)) -> WindowCfg {
        let mut c = WindowCfg {
            x: 10,
            y: 20,
            w: 200,
            h: 100,
            ..Default::default()
        };
        f(&mut c);
        c
    }

    fn pos(g: Geometry) -> (i32, i32) {
        (g.x, g.y)
    }

    #[test]
    fn widgets_follow_karamba_line() {
        let root = (1920, 1080);
        assert_eq!(
            geometry(&cfg(|_| {}), MON, root, None, 100),
            Geometry {
                x: 10,
                y: 20,
                strut: None
            }
        );
        let g = geometry(
            &cfg(|c| (c.right, c.bottom) = (true, true)),
            MON,
            root,
            None,
            100,
        );
        assert_eq!(pos(g), (1720, 980));
        let g = geometry(
            &cfg(|c| (c.left, c.top) = (true, true)),
            MON,
            root,
            None,
            100,
        );
        assert_eq!(pos(g), (0, 0));
        // A saved position wins over RIGHT/BOTTOM, as in the original.
        let g = geometry(&cfg(|c| c.right = true), MON, root, Some((5, 6)), 100);
        assert_eq!(pos(g), (5, 6));
        let g = geometry(&cfg(|c| c.center = true), MON, root, None, 100);
        assert_eq!(pos(g), (860, 20));
    }

    #[test]
    fn bars_reserve_their_edge() {
        let root = (1920, 1080);
        let g = geometry(&cfg(|c| c.topbar = true), MON, root, None, 100);
        assert_eq!(pos(g), (10, 0));
        assert_eq!(g.strut, Some([0, 0, 100, 0, 0, 0, 0, 0, 0, 1919, 0, 0]));

        // Centered dock: the whole bottom edge of the monitor is reserved, except the
        // room left above the icons for magnification.
        let g = geometry(
            &cfg(|c| (c.bottombar, c.center) = (true, true)),
            MON,
            root,
            None,
            68,
        );
        assert_eq!(pos(g), (860, 980));
        assert_eq!(g.strut, Some([0, 0, 0, 68, 0, 0, 0, 0, 0, 0, 0, 1919]));

        let g = geometry(&cfg(|c| c.rightbar = true), MON, root, None, 200);
        assert_eq!(pos(g), (1720, 20));
        assert_eq!(g.strut, Some([0, 200, 0, 0, 0, 0, 0, 1079, 0, 0, 0, 0]));
        let g = geometry(&cfg(|c| c.leftbar = true), MON, root, Some((50, 50)), 200);
        assert_eq!(pos(g), (0, 20));
        assert_eq!(g.strut, Some([200, 0, 0, 0, 0, 1079, 0, 0, 0, 0, 0, 0]));
    }

    #[test]
    fn struts_count_from_the_screen_edge_on_multihead() {
        // Left monitor is shorter than the right one: its bottom bar must reserve the gap
        // below it too, or windows on the right monitor would lose that space instead.
        let left = Rect {
            x: 0,
            y: 0,
            w: 1280,
            h: 1024,
        };
        let right = Rect {
            x: 1280,
            y: 0,
            w: 1920,
            h: 1200,
        };
        let root = (3200, 1200);
        let g = geometry(&cfg(|c| c.bottombar = true), left, root, None, 100);
        assert_eq!(pos(g), (10, 924));
        assert_eq!(g.strut, Some([0, 0, 0, 276, 0, 0, 0, 0, 0, 0, 0, 1279]));
        let g = geometry(
            &cfg(|c| (c.right, c.top) = (true, true)),
            right,
            root,
            None,
            100,
        );
        assert_eq!(pos(g), (3000, 0));
        let g = geometry(&cfg(|c| c.rightbar = true), right, root, None, 200);
        assert_eq!(g.strut.map(|s| (s[1], s[6], s[7])), Some((200, 0, 1199)));
    }
}

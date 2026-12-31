//! Port of `Karamba::parseConfig` and `Karamba::setSensor` (src/karamba.cpp).

use std::collections::HashMap;

use super::ast::*;
use super::lineparser::LineParser;

#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    /// The original refuses themes without a KARAMBA line.
    NoKaramba,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::NoKaramba => f.write_str("theme has no KARAMBA line"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Physical lines joined on trailing `\` (`ThemeFile::nextLine`).
pub fn logical_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    while let Some(first) = it.next() {
        let mut line = first.to_string();
        while line.ends_with('\\') {
            line.pop();
            match it.next() {
                Some(next) => line.push_str(next),
                None => break,
            }
        }
        out.push(line);
    }
    out
}

struct Parser {
    theme: Theme,
    found_karamba: bool,
    default_text: TextProps,
    sensor_keys: HashMap<String, usize>,
}

pub fn parse(text: &str) -> Result<Theme, ParseError> {
    let mut p = Parser {
        theme: Theme::default(),
        found_karamba: false,
        default_text: TextProps::default(),
        sensor_keys: HashMap::new(),
    };
    p.theme.window.temp_unit = 'C';
    let mut offsets: Vec<(i32, i32)> = vec![(0, 0)];
    for line in logical_lines(text) {
        let lp = LineParser::new(&line);
        let (ox, oy) = *offsets.last().unwrap_or(&(0, 0));
        let x = lp.get_int("X", 0) + ox;
        let y = lp.get_int("Y", 0) + oy;
        let w = lp.get_int("W", 0);
        let h = lp.get_int("H", 0);
        let hidden = lp.get_bool("HIDDEN", false);
        let name = lp.get_string("NAME").filter(|n| !n.is_empty());
        let meter = |kind| MeterDef {
            x,
            y,
            w,
            h,
            name: name.clone(),
            hidden,
            kind,
            binding: None,
        };

        match lp.meter() {
            "KARAMBA" if !p.found_karamba => {
                p.found_karamba = true;
                p.theme.window = karamba(&lp, x, y, w, h);
            }
            "THEME" => {
                if let Some(path) = lp.get_string("PATH") {
                    p.theme.subthemes.push(path);
                }
            }
            "<GROUP>" => offsets.push((ox + lp.get_int("X", 0), oy + lp.get_int("Y", 0))),
            "</GROUP>" => {
                if offsets.len() > 1 {
                    offsets.pop();
                }
            }
            "CLICKAREA" => {
                let m = meter(MeterKind::ClickArea {
                    onclick: lp.get_string("ONCLICK").unwrap_or_default(),
                    preview: lp.get_bool("PREVIEW", false),
                    hover: lp
                        .get_color("HOVERCOLOR")
                        .map(|c| (c, lp.get_int("HOVERRADIUS", 8).max(0))),
                });
                p.push_meter(
                    &lp,
                    MeterDef {
                        hidden: false,
                        name: None,
                        ..m
                    },
                );
            }
            "SENSOR=PROGRAM" => {
                p.set_sensor(&lp);
            }
            "IMAGE" => {
                // XROLL/YROLL are absolute theme coordinates, defaulting to the image's.
                let roll = lp
                    .get_string("PATHROLL")
                    .filter(|s| !s.is_empty())
                    .map(|path| {
                        let xon = lp.get_int("XROLL", 0);
                        let yon = lp.get_int("YROLL", 0);
                        Rollover {
                            path,
                            x: if xon <= 0 { x } else { xon },
                            y: if yon <= 0 { y } else { yon },
                        }
                    });
                let zoom = lp
                    .get_string("ZOOM")
                    .and_then(|z| z.parse::<f32>().ok())
                    .filter(|z| z.is_finite())
                    .map_or(1.0, |z| z.max(1.0));
                // Extension `ICON=name ICONSIZE=n`: an icon from the desktop's icon theme.
                let path = match lp.get_string("ICON").filter(|s| !s.is_empty()) {
                    Some(name) => format!(
                        "{}{}:{name}",
                        crate::render::image::ICON_PREFIX,
                        lp.get_int("ICONSIZE", 22).clamp(8, 256)
                    ),
                    None => lp.get_string("PATH").unwrap_or_default(),
                };
                let m = meter(MeterKind::Image {
                    path,
                    zoom,
                    tooltip: lp.get_string("TOOLTIP").filter(|t| !t.is_empty()),
                    roll,
                });
                p.push_meter(&lp, m);
            }
            "DOCK" => {
                let zoom = lp
                    .get_string("ZOOM")
                    .and_then(|z| z.parse::<f32>().ok())
                    .filter(|z| z.is_finite())
                    .map_or(1.0, |z| z.max(1.0));
                let slots = p.theme.dock.take().map(|d| d.slots).unwrap_or_default();
                p.theme.dock = Some(DockDef {
                    x,
                    y,
                    icon_size: lp.get_int("ICONSIZE", 48).max(8),
                    spacing: lp.get_int("SPACING", 8).max(0),
                    zoom,
                    shelf: lp.get_string("SHELF").filter(|s| !s.is_empty()),
                    shelf_y: lp.get_int("SHELFY", y),
                    panel: lp.get_bool("PANEL", false).then(|| DockPanel {
                        color: lp.get_color("PANELCOLOR").unwrap_or(Color {
                            r: 24,
                            g: 25,
                            b: 33,
                            a: 215,
                        }),
                        radius: lp.get_int("PANELRADIUS", 18).max(0),
                        padding: lp.get_int("PANELPAD", 10).max(0),
                    }),
                    transparent: lp.get_bool("TRANSPARENT", false),
                    slots,
                });
            }
            "DOCKAPP" => {
                let ids: Vec<String> = lp
                    .get_string("IDS")
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(str::to_string)
                    .collect();
                if !ids.is_empty() {
                    p.theme
                        .dock
                        .get_or_insert_with(|| DockDef {
                            x: 0,
                            y: 0,
                            icon_size: 48,
                            spacing: 8,
                            zoom: 1.0,
                            shelf: None,
                            shelf_y: 0,
                            panel: None,
                            transparent: false,
                            slots: Vec::new(),
                        })
                        .slots
                        .push(ids);
                }
            }
            "DEFAULTFONT" => {
                p.default_text = TextProps {
                    color: lp.get_color("COLOR").unwrap_or(Color::BLACK),
                    bg_color: lp.get_color("BGCOLOR").unwrap_or(Color::WHITE),
                    font: lp.get_string("FONT").unwrap_or_else(|| "Helvetica".into()),
                    font_size: lp.get_int("FONTSIZE", 12),
                    align: Align::parse(
                        &lp.get_string("ALIGN").unwrap_or_else(|| "LEFT".into()),
                        Align::Left,
                    ),
                    fixed_pitch: lp.get_bool("FIXEDPITCH", false),
                    shadow: lp.get_int("SHADOW", 0),
                };
            }
            m @ ("TEXT" | "RICHTEXT" | "INPUT" | "CLICKMAP") => {
                let d = &p.default_text;
                let props = TextProps {
                    color: lp.get_color("COLOR").unwrap_or(d.color),
                    bg_color: lp.get_color("BGCOLOR").unwrap_or(d.bg_color),
                    font: lp.get_string("FONT").unwrap_or_else(|| d.font.clone()),
                    font_size: lp.get_int("FONTSIZE", d.font_size),
                    align: Align::parse(
                        &lp.get_string("ALIGN")
                            .unwrap_or_else(|| d.align.as_str().into()),
                        Align::Left,
                    ),
                    // The original reads FIXEDPITCH with getInt here.
                    fixed_pitch: lp.get_int("FIXEDPITCH", i32::from(d.fixed_pitch)) != 0,
                    shadow: lp.get_int("SHADOW", d.shadow),
                };
                match m {
                    "TEXT" | "RICHTEXT" => {
                        let rich = m == "RICHTEXT";
                        let value = lp.get_string("VALUE").unwrap_or_default();
                        p.push_meter(&lp, meter(MeterKind::Text { value, props, rich }));
                    }
                    _ => p.warn(&line, &format!("{m} meters are not supported")),
                }
            }
            "BAR" => {
                let path = lp.get_string("PATH").unwrap_or_default();
                let color = if path.is_empty() {
                    lp.get_color("COLOR")
                } else {
                    None
                };
                let m = meter(MeterKind::Bar {
                    path,
                    vertical: lp.get_bool("VERTICAL", false),
                    min: lp.get_int("MIN", 0),
                    max: lp.get_int("MAX", 100),
                    value: lp.get_int("VALUE", 0),
                    color,
                });
                p.push_meter(&lp, m);
            }
            "GRAPH" => {
                let points = lp.get_int("POINTS", 0);
                let m = meter(MeterKind::Graph {
                    points: if points <= 0 { 50 } else { points },
                    min: lp.get_int("MIN", 0),
                    max: lp.get_int("MAX", 100),
                    plot_down: lp
                        .get_string("PLOT")
                        .is_some_and(|s| s.eq_ignore_ascii_case("down")),
                    scroll_left: lp
                        .get_string("SCROLL")
                        .is_some_and(|s| s.eq_ignore_ascii_case("left")),
                    color: lp.get_color("COLOR").unwrap_or(Color::BLACK),
                    fill: lp
                        .get_string("FILLCOLOR")
                        .filter(|s| !s.is_empty())
                        .and(lp.get_color("FILLCOLOR")),
                });
                p.push_meter(&lp, m);
            }
            _ => {}
        }
    }
    if !p.found_karamba {
        return Err(ParseError::NoKaramba);
    }
    p.theme.default_text = p.default_text;
    Ok(p.theme)
}

fn karamba(lp: &LineParser, x: i32, y: i32, w: i32, h: i32) -> WindowCfg {
    let (w, h) = if w == 0 || h == 0 { (300, 300) } else { (w, h) };
    let interval = lp.get_int("INTERVAL", 0);
    WindowCfg {
        x: x.max(0),
        y: y.max(0),
        w,
        h,
        locked: lp.get_bool("LOCKED", false),
        right: lp.get_bool("RIGHT", false),
        left: lp.get_bool("LEFT", false),
        bottom: lp.get_bool("BOTTOM", false),
        top: lp.get_bool("TOP", false),
        ontop: lp.get_bool("ONTOP", false),
        managed: lp.get_bool("MANAGED", false),
        onalldesktops: lp.get_bool("ONALLDESKTOPS", false),
        topbar: lp.get_bool("TOPBAR", false),
        bottombar: lp.get_bool("BOTTOMBAR", false),
        leftbar: lp.get_bool("LEFTBAR", false),
        rightbar: lp.get_bool("RIGHTBAR", false),
        center: lp.get_bool("CENTER", false),
        no_reserve: !lp.get_bool("RESERVE", true),
        interval: if interval == 0 { 1000 } else { interval },
        temp_unit: lp
            .get_string("TEMPUNIT")
            .and_then(|s| s.chars().next())
            .map_or('C', |c| c.to_ascii_uppercase()),
    }
}

impl Parser {
    fn warn(&mut self, line: &str, msg: &str) {
        self.theme.warnings.push(format!("{msg}: {}", line.trim()));
    }

    fn push_meter(&mut self, lp: &LineParser, mut m: MeterDef) {
        m.binding = self.set_sensor(lp);
        self.theme.meters.push(m);
    }

    fn sensor(
        &mut self,
        key: String,
        interval: i32,
        default_interval: i32,
        kind: impl FnOnce() -> SensorKind,
    ) -> usize {
        if let Some(&i) = self.sensor_keys.get(&key) {
            return i;
        }
        let i = self.theme.sensors.len();
        let interval = if interval == 0 {
            default_interval
        } else {
            interval
        };
        self.theme.sensors.push(SensorDef {
            key: key.clone(),
            kind: kind(),
            interval,
        });
        self.sensor_keys.insert(key, i);
        i
    }

    /// Creates or reuses the sensor named by `SENSOR=` and returns this line's parameters.
    fn set_sensor(&mut self, lp: &LineParser) -> Option<Binding> {
        let sens = lp.get_string("SENSOR").unwrap_or_default().to_uppercase();
        let interval = lp.get_int("INTERVAL", 0);
        let format = lp.get_string("FORMAT").unwrap_or_default();
        let decimals = lp
            .get_string("DECIMALS")
            .and_then(|d| d.trim().parse().ok())
            .unwrap_or(0);
        let mut b = Binding {
            format,
            decimals,
            ..Binding::default()
        };
        b.sensor = match sens.as_str() {
            "" => return None,
            "CPU" => {
                let cpu = lp.get_string("CPU").unwrap_or_default();
                self.sensor(format!("CPU{cpu}"), interval, 1000, || SensorKind::Cpu {
                    cpu,
                })
            }
            "MEMORY" => self.sensor("MEMORY".into(), interval, 3000, || SensorKind::Memory),
            "DISK" => {
                let mut mnt = lp.get_string("MOUNTPOINT").unwrap_or_default();
                if mnt.is_empty() {
                    mnt = "/".into();
                }
                if mnt.len() > 1 && mnt.ends_with('/') {
                    mnt.pop();
                }
                b.mountpoint = mnt;
                self.sensor("DISK".into(), interval, 5000, || SensorKind::Disk)
            }
            "NETWORK" => {
                let device = lp.get_string("DEVICE").unwrap_or_default();
                self.sensor(format!("NETWORK{device}"), interval, 2000, || {
                    SensorKind::Network {
                        device: device.to_lowercase(),
                    }
                })
            }
            "UPTIME" => self.sensor("UPTIME".into(), interval, 1000, || SensorKind::Uptime),
            "SENSOR" => {
                b.sensor_type = lp.get_string("TYPE").unwrap_or_default();
                let fahrenheit = self.theme.window.temp_unit == 'F';
                self.sensor("SENSOR".into(), interval, 5000, || SensorKind::Hwmon {
                    fahrenheit,
                })
            }
            "TEXTFILE" => {
                let path = lp.get_string("PATH").unwrap_or_default();
                b.line = lp.get_int("LINE", 0);
                let rdf = lp.get_bool("RDF", false);
                self.sensor(format!("TEXTFILE{path}"), interval, 60000, || {
                    SensorKind::TextFile { path, rdf }
                })
            }
            "TIME" => self.sensor("DATE".into(), interval, 1000, || SensorKind::Time),
            "PROGRAM" => {
                let command = lp.get_string("PROGRAM").unwrap_or_default();
                let name = lp
                    .get_string("PROGRAMNAME")
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| command.clone());
                b.line = lp.get_int("LINE", 0);
                let encoding = lp.get_string("ENCODING").unwrap_or_default().to_lowercase();
                let latin1 = matches!(
                    encoding.as_str(),
                    "iso-8859-1" | "iso8859-1" | "latin1" | "latin-1"
                );
                self.sensor(format!("PROGRAM{name}"), interval, 60000, || {
                    SensorKind::Program { command, latin1 }
                })
            }
            "KERNEL" => self.sensor("KERNEL".into(), interval, 60000, || SensorKind::Uname {
                default_format: "%r",
            }),
            "HOSTNAME" => self.sensor("HOSTNAME".into(), interval, 60000, || SensorKind::Uname {
                default_format: "%n",
            }),
            other => {
                let msg = format!("sensor {other} is not supported");
                self.theme.warnings.push(msg);
                return None;
            }
        };
        Some(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuation_lines_are_joined() {
        assert_eq!(logical_lines("a \\\nb\r\nc"), vec!["a b", "c"]);
    }

    #[test]
    fn requires_karamba_and_uses_only_the_first() {
        assert_eq!(parse("text x=1"), Err(ParseError::NoKaramba));
        let t = parse("karamba x=-5 y=7 w=0 h=10\nkaramba x=1 y=1 w=50 h=50").unwrap();
        assert_eq!(
            (t.window.x, t.window.y, t.window.w, t.window.h),
            (0, 7, 300, 300)
        );
        assert_eq!(t.window.interval, 1000);
    }

    #[test]
    fn window_flags() {
        let t = parse(
            "KARAMBA x=0 y=0 w=200 h=600 locked=true right=true ontop=1 tempunit=f interval=500",
        )
        .unwrap();
        let w = &t.window;
        assert!(w.locked && w.right && w.ontop && !w.left && !w.is_bar() && !w.center);
        assert_eq!((w.temp_unit, w.interval), ('F', 500));
        let t = parse("karamba w=400 h=64 bottombar=true center=true").unwrap();
        assert!(t.window.bottombar && t.window.center && t.window.is_bar());
        assert!(!t.window.no_reserve);
        let t = parse("karamba w=400 h=64 bottombar=true reserve=false").unwrap();
        assert!(t.window.no_reserve);
    }

    #[test]
    fn groups_offset_meter_positions() {
        let t = parse(
            "karamba w=10 h=10\n<group> x=10 y=20\n<group> x=1 y=1\ntext x=5 y=5\n</group>\ntext x=5 y=5\n</group>\ntext x=5 y=5",
        )
        .unwrap();
        let pos: Vec<_> = t.meters.iter().map(|m| (m.x, m.y)).collect();
        assert_eq!(pos, vec![(16, 26), (15, 25), (5, 5)]);
    }

    #[test]
    fn image_icon_names_a_theme_icon() {
        let t = parse(
            "karamba w=10 h=10\nimage icon=cpu iconsize=20 path=x.png\nimage icon=computer\nimage path=a.png",
        )
        .unwrap();
        let paths: Vec<_> = t
            .meters
            .iter()
            .map(|m| match &m.kind {
                MeterKind::Image { path, .. } => path.as_str(),
                k => panic!("{k:?}"),
            })
            .collect();
        assert_eq!(paths, ["icon:20:cpu", "icon:22:computer", "a.png"]);
    }

    #[test]
    fn text_inherits_defaultfont() {
        let t = parse(
            "karamba w=10 h=10\ntext value=a\ndefaultfont font=\"DejaVu Sans\" fontsize=14 shadow=1 align=right\ntext value=b color=1,2,3 align=bogus",
        )
        .unwrap();
        let props = |i: usize| match &t.meters[i].kind {
            MeterKind::Text { props, .. } => props.clone(),
            k => panic!("{k:?}"),
        };
        assert_eq!(props(0), TextProps::default());
        let p = props(1);
        assert_eq!(p.font, "DejaVu Sans");
        assert_eq!((p.font_size, p.shadow), (14, 1));
        assert_eq!(p.color, Color::rgb(1, 2, 3));
        assert_eq!(p.bg_color, Color::WHITE);
        // Unknown ALIGN keeps the constructor default (left), not the DEFAULTFONT value.
        assert_eq!(p.align, Align::Left);
    }

    #[test]
    fn sensors_are_shared_by_key_with_default_intervals() {
        let t = parse(
            "karamba w=10 h=10\n\
             text sensor=cpu cpu=0 format=%v\n\
             bar sensor=cpu cpu=0 interval=99 path=b.png\n\
             graph sensor=cpu points=20\n\
             text sensor=memory format=%um\n\
             text sensor=disk mountpoint=/home/ format=%fp\n\
             text sensor=network device=ETH0 decimals=2\n\
             text sensor=time format=\"hh:mm:ss\"\n\
             sensor=program programname=p program=\"echo 1 2\" interval=1500\n\
             text sensor=program programname=p line=-1 format=\"%2\"\n\
             text sensor=rss source=x",
        )
        .unwrap();
        let s: Vec<_> = t
            .sensors
            .iter()
            .map(|s| (s.key.as_str(), s.interval))
            .collect();
        assert_eq!(
            s,
            vec![
                ("CPU0", 1000),
                ("CPU", 1000),
                ("MEMORY", 3000),
                ("DISK", 5000),
                ("NETWORKETH0", 2000),
                ("DATE", 1000),
                ("PROGRAMp", 1500),
            ]
        );
        let b = |i: usize| t.meters[i].binding.clone().unwrap();
        assert_eq!(b(1).sensor, 0);
        assert_eq!(b(4).mountpoint, "/home");
        assert_eq!(b(5).decimals, 2);
        assert_eq!(
            t.sensors[4].kind,
            SensorKind::Network {
                device: "eth0".into()
            }
        );
        assert_eq!(
            (b(7).sensor, b(7).line, b(7).format.as_str()),
            (6, -1, "%2")
        );
        assert!(t.meters[8].binding.is_none());
        assert_eq!(t.warnings.len(), 1);
    }

    #[test]
    fn graph_and_bar_defaults() {
        let t = parse("karamba w=10 h=10\ngraph w=100 h=20 fillcolor=1,1,1\nbar w=10 h=5 color=9,9,9 vertical=true").unwrap();
        assert_eq!(
            t.meters[0].kind,
            MeterKind::Graph {
                points: 50,
                min: 0,
                max: 100,
                plot_down: false,
                scroll_left: false,
                color: Color::BLACK,
                fill: Some(Color::rgb(1, 1, 1)),
            }
        );
        assert_eq!(
            t.meters[1].kind,
            MeterKind::Bar {
                path: String::new(),
                vertical: true,
                min: 0,
                max: 100,
                value: 0,
                color: Some(Color::rgb(9, 9, 9))
            }
        );
    }

    #[test]
    fn comments_and_unknown_lines_are_ignored() {
        let t = parse("# comment\nkaramba w=10 h=10\n#text x=1 value=no\nfoo bar=1").unwrap();
        assert!(t.meters.is_empty());
        assert!(t.warnings.is_empty());
    }
}

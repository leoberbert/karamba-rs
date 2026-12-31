//! Parsed representation of a `.theme` file.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

impl Align {
    /// `TextField::setAlignment(QString)`: unknown values keep the previous alignment.
    pub fn parse(s: &str, previous: Align) -> Align {
        match s.to_uppercase().as_str() {
            "" | "LEFT" => Align::Left,
            "RIGHT" => Align::Right,
            "CENTER" => Align::Center,
            _ => previous,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Align::Left => "LEFT",
            Align::Center => "CENTER",
            Align::Right => "RIGHT",
        }
    }
}

/// Font properties shared by TEXT-like meters (`TextField` in the original).
#[derive(Clone, Debug, PartialEq)]
pub struct TextProps {
    pub color: Color,
    pub bg_color: Color,
    pub font: String,
    /// Pixel size: `TextLabel::setFontSize` calls `QFont::setPixelSize`.
    pub font_size: i32,
    pub align: Align,
    pub fixed_pitch: bool,
    pub shadow: i32,
}

impl Default for TextProps {
    /// `TextField::TextField()` defaults, used when the theme has no DEFAULTFONT.
    fn default() -> Self {
        Self {
            color: Color::rgb(192, 192, 192),
            bg_color: Color::BLACK,
            font: "Helvetica".into(),
            font_size: 12,
            align: Align::Left,
            fixed_pitch: false,
            shadow: 0,
        }
    }
}

/// The `KARAMBA` line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowCfg {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub locked: bool,
    pub right: bool,
    pub left: bool,
    pub bottom: bool,
    pub top: bool,
    pub ontop: bool,
    pub managed: bool,
    pub onalldesktops: bool,
    pub topbar: bool,
    pub bottombar: bool,
    pub leftbar: bool,
    pub rightbar: bool,
    /// Extension `CENTER=true`: center along the anchored edge (docks). The original
    /// only had absolute coordinates, computed for one screen resolution.
    pub center: bool,
    /// Extension `RESERVE=false`: a bar that lets maximized windows cover its strip.
    pub no_reserve: bool,
    /// Script step interval (ms). Without scripting it only documents the theme.
    pub interval: i32,
    /// `TEMPUNIT`: 'C' or 'F'.
    pub temp_unit: char,
}

impl WindowCfg {
    pub fn is_bar(&self) -> bool {
        self.topbar || self.bottombar || self.leftbar || self.rightbar
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rollover {
    pub path: String,
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MeterKind {
    Text {
        value: String,
        props: TextProps,
        /// RICHTEXT is rendered as plain text with markup stripped.
        rich: bool,
    },
    Image {
        path: String,
        /// Extension `ZOOM=`: peak hover magnification. Images above 1 form the dock's
        /// magnified row and are drawn at W x H (their own size without W/H) at rest.
        zoom: f32,
        /// `TOOLTIP=`: label shown while the pointer rests on the image (above the icon
        /// for magnified ones).
        tooltip: Option<String>,
        /// `PATHROLL=`: image shown at (`XROLL`, `YROLL`) while the pointer is over this one.
        roll: Option<Rollover>,
    },
    Bar {
        path: String,
        vertical: bool,
        min: i32,
        max: i32,
        value: i32,
        /// Extension: solid fill when no PATH is given.
        color: Option<Color>,
    },
    Graph {
        points: i32,
        min: i32,
        max: i32,
        plot_down: bool,
        scroll_left: bool,
        color: Color,
        fill: Option<Color>,
    },
    ClickArea {
        onclick: String,
        preview: bool,
        /// Extension `HOVERCOLOR=r,g,b,a HOVERRADIUS=n`: rounded highlight drawn behind
        /// the area's meters while the pointer is over it.
        hover: Option<(Color, i32)>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeterDef {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub name: Option<String>,
    pub hidden: bool,
    pub kind: MeterKind,
    pub binding: Option<Binding>,
}

/// `SensorParams`: per-meter parameters of a shared sensor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Binding {
    pub sensor: usize,
    pub format: String,
    pub decimals: i32,
    pub line: i32,
    pub mountpoint: String,
    pub sensor_type: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SensorKind {
    Cpu {
        cpu: String,
    },
    Memory,
    Disk,
    Network {
        device: String,
    },
    Uptime,
    /// lm-sensors (`SENSOR=SENSOR`), read from /sys/class/hwmon.
    Hwmon {
        fahrenheit: bool,
    },
    TextFile {
        path: String,
        rdf: bool,
    },
    Time,
    Program {
        command: String,
        latin1: bool,
    },
    /// Extensions: `SENSOR=KERNEL` / `SENSOR=HOSTNAME`.
    Uname {
        default_format: &'static str,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SensorDef {
    /// Sharing key, e.g. `CPU0`, `NETWORKeth0`, `PROGRAMmyprog`.
    pub key: String,
    pub kind: SensorKind,
    /// Milliseconds; negative means "update once" (the original never starts the timer).
    pub interval: i32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Theme {
    pub window: WindowCfg,
    pub meters: Vec<MeterDef>,
    pub sensors: Vec<SensorDef>,
    /// `THEME PATH=...` lines.
    pub subthemes: Vec<String>,
    pub warnings: Vec<String>,
    /// Last DEFAULTFONT, also used for tooltips.
    pub default_text: TextProps,
    pub dock: Option<DockDef>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DockPanel {
    pub color: Color,
    pub radius: i32,
    /// Space between the panel's edge and the icons.
    pub padding: i32,
}

/// Extension `DOCK`: a row of installed applications with their own icons.
#[derive(Clone, Debug, PartialEq)]
pub struct DockDef {
    /// First icon's top-left corner; X is also the margin kept on the right.
    pub x: i32,
    pub y: i32,
    pub icon_size: i32,
    pub spacing: i32,
    pub zoom: f32,
    /// Band stretched across the dock (its ends keep their shape).
    pub shelf: Option<String>,
    pub shelf_y: i32,
    /// Rounded translucent panel behind the icons, as in Noctalia's dock.
    pub panel: Option<DockPanel>,
    /// `TRANSPARENT=true`: starts without the panel/shelf, until the menu says otherwise.
    pub transparent: bool,
    /// `DOCKAPP IDS="a b c"`: for each slot, the first installed desktop entry is used.
    pub slots: Vec<Vec<String>>,
}

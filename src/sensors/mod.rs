//! Runtime sensors. Each sensor is shared by all meters bound to it and refreshed
//! on its own interval; meters receive formatted strings, as in the original.

pub mod cpu;
pub mod disk;
pub mod format;
pub mod hwmon;
pub mod memory;
pub mod network;
pub mod program;
pub mod time;

use crate::theme::{Binding, SensorKind};

pub enum Sensor {
    Cpu(cpu::Cpu),
    Memory(memory::Memory),
    Disk(disk::Disk),
    Network(network::Network),
    Uptime(u64),
    Hwmon(hwmon::Hwmon),
    TextFile {
        path: String,
        rdf: bool,
        lines: Vec<String>,
    },
    Time(time::Tm),
    /// `output` is `None` until the first run completes.
    Program {
        command: String,
        latin1: bool,
        output: Option<String>,
        running: bool,
    },
    Uname {
        default_format: &'static str,
        fields: [String; 5],
    },
}

fn uname_fields() -> [String; 5] {
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    // SAFETY: uname fills the provided struct.
    if unsafe { libc::uname(&mut u) } != 0 {
        return Default::default();
    }
    let s = |f: &[libc::c_char]| {
        // SAFETY: utsname fields are NUL-terminated.
        unsafe { std::ffi::CStr::from_ptr(f.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    };
    [
        s(&u.sysname),
        s(&u.nodename),
        s(&u.release),
        s(&u.version),
        s(&u.machine),
    ]
}

impl Sensor {
    pub fn new(kind: &SensorKind) -> Self {
        match kind {
            SensorKind::Cpu { cpu } => Sensor::Cpu(cpu::Cpu::new(cpu)),
            SensorKind::Memory => Sensor::Memory(memory::Memory {
                info: Default::default(),
            }),
            SensorKind::Disk => Sensor::Disk(disk::Disk::default()),
            SensorKind::Network { device } => Sensor::Network(network::Network::new(device)),
            SensorKind::Uptime => Sensor::Uptime(0),
            SensorKind::Hwmon { fahrenheit } => Sensor::Hwmon(hwmon::Hwmon {
                fahrenheit: *fahrenheit,
                values: Default::default(),
            }),
            SensorKind::TextFile { path, rdf } => Sensor::TextFile {
                path: path.clone(),
                rdf: *rdf,
                lines: Vec::new(),
            },
            SensorKind::Time => Sensor::Time(time::Tm::default()),
            SensorKind::Program { command, latin1 } => Sensor::Program {
                command: command.clone(),
                latin1: *latin1,
                output: None,
                running: false,
            },
            SensorKind::Uname { default_format } => Sensor::Uname {
                default_format,
                fields: Default::default(),
            },
        }
    }

    /// Takes a new reading. Program sensors run asynchronously and are not refreshed here.
    pub fn refresh(&mut self) {
        match self {
            Sensor::Cpu(c) => c.refresh(),
            Sensor::Memory(m) => m.refresh(),
            Sensor::Disk(d) => d.refresh(),
            Sensor::Network(n) => n.refresh(),
            Sensor::Uptime(s) => *s = time::uptime_secs(),
            Sensor::Hwmon(h) => h.refresh(),
            Sensor::TextFile { path, rdf, lines } => {
                let text = std::fs::read(&*path)
                    .map(crate::theme::decode_text)
                    .unwrap_or_default();
                *lines = if *rdf {
                    program::rdf_lines(&text)
                } else {
                    text.lines().map(str::to_string).collect()
                };
            }
            Sensor::Time(t) => *t = time::now(),
            Sensor::Program { .. } => {}
            Sensor::Uname { fields, .. } => *fields = uname_fields(),
        }
    }

    /// The string pushed to a bound meter, or `None` to leave it untouched.
    pub fn value(&mut self, b: &Binding) -> Option<String> {
        Some(match self {
            Sensor::Cpu(c) => cpu::format(&b.format, &c.load),
            Sensor::Memory(m) => memory::format(&b.format, &m.info),
            Sensor::Disk(d) => disk::format(&b.format, &d.stats(&b.mountpoint)),
            Sensor::Network(n) => {
                network::format(&b.format, n.rx, n.tx, b.decimals, &n.device, &n.ip)
            }
            Sensor::Uptime(s) => time::uptime_format(&b.format, *s),
            Sensor::Hwmon(h) => h.format(&b.format, &b.sensor_type),
            Sensor::TextFile { lines, .. } => return program::textfile_value(lines, b.line),
            Sensor::Time(t) => {
                let fmt = if b.format.is_empty() {
                    "hh:mm"
                } else {
                    &b.format
                };
                time::qt_format(fmt, t, time::locale_names())
            }
            Sensor::Program { output, .. } => {
                let selected = program::select_line(output.as_deref()?, b.line);
                program::apply_format(&selected, &b.format)
            }
            Sensor::Uname {
                default_format,
                fields,
            } => {
                let fmt = if b.format.is_empty() {
                    *default_format
                } else {
                    &b.format
                };
                ["%s", "%n", "%r", "%v", "%m"]
                    .iter()
                    .zip(fields.iter())
                    .fold(fmt.to_string(), |acc, (t, v)| acc.replace(t, v))
            }
        })
    }

    /// `Sensor::setMaxValue`: overrides the meter's MAX when the sensor knows its range.
    pub fn max_for(&mut self, b: &Binding) -> Option<i32> {
        match self {
            Sensor::Cpu(_) => Some(100),
            Sensor::Memory(m) => memory::max_for(&b.format, &m.info),
            Sensor::Disk(d) => Some(disk::max_for(&b.format, &d.stats(&b.mountpoint))),
            _ => None,
        }
    }
}

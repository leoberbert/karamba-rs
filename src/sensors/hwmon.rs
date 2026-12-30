//! `SensorSensor` (lm-sensors): the original parsed `sensors` output into `label -> value`;
//! the same map is built from /sys/class/hwmon without spawning a process.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

fn read_trim(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// Adds `label -> value` for every `{temp,fan,in}N_input` of one hwmon device.
pub fn read_device(dir: &Path, fahrenheit: bool, out: &mut HashMap<String, String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut inputs: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with("_input"))
        .collect();
    inputs.sort();
    for input in inputs {
        let base = &input[..input.len() - "_input".len()];
        let Some(raw) = read_trim(&dir.join(&input)).and_then(|v| v.parse::<f64>().ok()) else {
            continue;
        };
        let value = if base.starts_with("temp") {
            let c = raw / 1000.0;
            format!(
                "{:.1}",
                if fahrenheit { c * 9.0 / 5.0 + 32.0 } else { c }.abs()
            )
        } else if base.starts_with("fan") {
            format!("{raw:.0}")
        } else if base.starts_with("in") {
            format!("{:.2}", (raw / 1000.0).abs())
        } else {
            continue;
        };
        let label = read_trim(&dir.join(format!("{base}_label")))
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| base.to_string());
        out.insert(label, value);
    }
}

pub fn read_all(fahrenheit: bool) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return out;
    };
    let mut dirs: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs {
        read_device(&d, fahrenheit, &mut out);
    }
    out
}

pub struct Hwmon {
    pub fahrenheit: bool,
    pub values: HashMap<String, String>,
}

impl Hwmon {
    pub fn refresh(&mut self) {
        self.values = read_all(self.fahrenheit);
    }

    pub fn format(&self, fmt: &str, sensor_type: &str) -> String {
        let fmt = if fmt.is_empty() { "%v" } else { fmt };
        let t = if sensor_type.is_empty() {
            "temp2"
        } else {
            sensor_type
        };
        super::format::replace_all_ci(fmt, "%v", self.values.get(t).map_or("", String::as_str))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_labels_and_units() {
        let dir = std::env::temp_dir().join(format!("karamba-hwmon-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for (f, v) in [
            ("temp1_input", "45500"),
            ("temp1_label", "Package id 0"),
            ("temp2_input", "38000"),
            ("fan1_input", "1200"),
            ("in0_input", "1250"),
            ("name", "coretemp"),
        ] {
            fs::write(dir.join(f), v).unwrap();
        }
        let mut c = HashMap::new();
        read_device(&dir, false, &mut c);
        let mut f = HashMap::new();
        read_device(&dir, true, &mut f);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(c["Package id 0"], "45.5");
        assert_eq!(c["temp2"], "38.0");
        assert_eq!(c["fan1"], "1200");
        assert_eq!(c["in0"], "1.25");
        assert_eq!(f["temp2"], "100.4");
        let h = Hwmon {
            fahrenheit: false,
            values: c,
        };
        assert_eq!(h.format("", ""), "38.0");
        assert_eq!(h.format("%v C", "Package id 0"), "45.5 C");
        assert_eq!(h.format("%v", "missing"), "");
    }
}

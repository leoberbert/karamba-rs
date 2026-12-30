//! `MemSensor`: /proc/meminfo, values in MB rounded half up.

use super::format::{apply_ci, round_half_up};

/// Values in kB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemInfo {
    pub total: i64,
    pub free: i64,
    pub buffers: i64,
    /// `Cached` + `SwapCached`, as in the original.
    pub cached: i64,
    pub swap_total: i64,
    pub swap_free: i64,
}

pub fn parse(meminfo: &str) -> MemInfo {
    let mut m = MemInfo::default();
    for line in meminfo.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let v: i64 = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        match key {
            "MemTotal" => m.total = v,
            "MemFree" => m.free = v,
            "Buffers" => m.buffers = v,
            "Cached" | "SwapCached" => m.cached += v,
            "SwapTotal" => m.swap_total = v,
            "SwapFree" => m.swap_free = v,
            _ => {}
        }
    }
    m
}

fn mb(kb: i64) -> String {
    round_half_up(kb as f64 / 1024.0).to_string()
}

pub fn format(fmt: &str, m: &MemInfo) -> String {
    let fmt = if fmt.is_empty() { "%um" } else { fmt };
    let used = m.total - m.free;
    let used_no_buffers = used - m.buffers - m.cached;
    let used_swap = m.swap_total - m.swap_free;
    apply_ci(
        fmt,
        &[
            ("%fmb", mb(m.total - used_no_buffers)),
            ("%fm", mb(m.total - used)),
            ("%umb", mb(used_no_buffers)),
            ("%um", mb(used)),
            ("%tm", mb(m.total)),
            ("%fs", mb(m.swap_total - used_swap)),
            ("%us", mb(used_swap)),
            ("%ts", mb(m.swap_total)),
        ],
    )
}

/// `MemSensor::setMaxValue`.
pub fn max_for(fmt: &str, m: &MemInfo) -> Option<i32> {
    match if fmt.is_empty() { "%um" } else { fmt } {
        "%fm" | "%um" | "%fmb" | "%umb" => Some((m.total / 1024) as i32),
        "%fs" | "%us" => Some((m.swap_total / 1024) as i32),
        _ => None,
    }
}

pub struct Memory {
    pub info: MemInfo,
}

impl Memory {
    pub fn refresh(&mut self) {
        self.info = std::fs::read_to_string("/proc/meminfo")
            .map(|s| parse(&s))
            .unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:        8192000 kB\nMemFree:         2048000 kB\nMemAvailable:    5000000 kB\n\
        Buffers:          102400 kB\nCached:          1024000 kB\nSwapCached:        10240 kB\n\
        SwapTotal:       2097152 kB\nSwapFree:        1048576 kB\n";

    #[test]
    fn parses_meminfo() {
        let m = parse(MEMINFO);
        assert_eq!(m.total, 8_192_000);
        assert_eq!(m.cached, 1_034_240);
        assert_eq!(m.swap_free, 1_048_576);
    }

    #[test]
    fn formats_megabytes() {
        let m = parse(MEMINFO);
        assert_eq!(format("", &m), "6000");
        assert_eq!(format("%UM/%tm MB", &m), "6000/8000 MB");
        assert_eq!(format("%umb %fmb", &m), "4890 3110");
        assert_eq!(format("%us/%ts %fs", &m), "1024/2048 1024");
        assert_eq!(max_for("", &m), Some(8000));
        assert_eq!(max_for("%us", &m), Some(2048));
        assert_eq!(max_for("%tm", &m), None);
    }
}

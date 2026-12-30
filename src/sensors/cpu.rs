//! `CPUSensor`: load from /proc/stat (user, nice, system and idle ticks only, like the original).

use super::format::replace_first_ci;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ticks {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
}

/// Ticks of the line whose first field is `name` (`cpu`, `cpu0`, ...).
pub fn parse_ticks(stat: &str, name: &str) -> Ticks {
    stat.lines()
        .find_map(|l| {
            let mut f = l.split_whitespace();
            (f.next()? == name).then_some(())?;
            let mut n = || f.next().and_then(|v| v.parse::<u64>().ok());
            Some(Ticks {
                user: n()?,
                nice: n()?,
                system: n()?,
                idle: n()?,
            })
        })
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Load {
    pub load: i32,
    pub user: i32,
    pub nice: i32,
    pub system: i32,
    pub idle: i32,
    pub suload: i32,
}

/// `CPUSensor::getCPULoad`.
pub fn compute(prev: Ticks, cur: Ticks) -> Load {
    let d = |a: u64, b: u64| a as f64 - b as f64;
    let (u, n, s, i) = (
        d(cur.user, prev.user),
        d(cur.nice, prev.nice),
        d(cur.system, prev.system),
        d(cur.idle, prev.idle),
    );
    let total = u + n + s + i;
    if total == 0.0 {
        return Load::default();
    }
    let pct = |v: f64| (100.0 * v / (total + 0.001) + 0.5) as i32;
    Load {
        load: pct(u + s + n),
        user: pct(u),
        nice: pct(n),
        system: pct(s),
        idle: pct(i),
        suload: pct(u + s),
    }
}

/// `CPUSensor::update`: each token is replaced only at its first occurrence.
pub fn format(fmt: &str, l: &Load) -> String {
    if fmt.is_empty() {
        return l.load.to_string();
    }
    [
        ("%load", l.load),
        ("%v", l.load),
        ("%user", l.user),
        ("%nice", l.nice),
        ("%system", l.system),
        ("%idle", l.idle),
        ("%suload", l.suload),
    ]
    .iter()
    .fold(fmt.to_string(), |acc, (t, v)| {
        replace_first_ci(&acc, t, &v.to_string())
    })
}

pub struct Cpu {
    name: String,
    prev: Ticks,
    pub load: Load,
}

impl Cpu {
    pub fn new(cpu: &str) -> Self {
        let digits = !cpu.is_empty() && cpu.bytes().all(|b| b.is_ascii_digit());
        let name = if digits {
            format!("cpu{cpu}")
        } else {
            "cpu".into()
        };
        let prev = Self::read(&name);
        Self {
            name,
            prev,
            load: Load::default(),
        }
    }

    fn read(name: &str) -> Ticks {
        std::fs::read_to_string("/proc/stat")
            .map(|s| parse_ticks(&s, name))
            .unwrap_or_default()
    }

    pub fn refresh(&mut self) {
        let cur = Self::read(&self.name);
        self.load = compute(self.prev, cur);
        self.prev = cur;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAT: &str = "cpu  100 10 50 840 5 0 0 0 0 0\ncpu0 60 5 25 410 1 0 0\ncpu1 40 5 25 430\ncpu10 1 1 1 1\nintr 1";

    #[test]
    fn parses_aggregate_and_per_core_lines() {
        assert_eq!(
            parse_ticks(STAT, "cpu"),
            Ticks {
                user: 100,
                nice: 10,
                system: 50,
                idle: 840
            }
        );
        assert_eq!(
            parse_ticks(STAT, "cpu1"),
            Ticks {
                user: 40,
                nice: 5,
                system: 25,
                idle: 430
            }
        );
        assert_eq!(parse_ticks(STAT, "cpu7"), Ticks::default());
    }

    #[test]
    fn load_percentages() {
        let prev = Ticks {
            user: 0,
            nice: 0,
            system: 0,
            idle: 0,
        };
        let cur = Ticks {
            user: 30,
            nice: 10,
            system: 10,
            idle: 50,
        };
        let l = compute(prev, cur);
        assert_eq!(
            l,
            Load {
                load: 50,
                user: 30,
                nice: 10,
                system: 10,
                idle: 50,
                suload: 40
            }
        );
        assert_eq!(compute(cur, cur), Load::default());
    }

    #[test]
    fn format_replaces_first_occurrence_only() {
        let l = Load {
            load: 42,
            user: 30,
            nice: 2,
            system: 10,
            idle: 58,
            suload: 40,
        };
        assert_eq!(format("", &l), "42");
        assert_eq!(format("%load% %LOAD%", &l), "42% %LOAD%");
        assert_eq!(
            format("u%user s%system i%idle su%suload v%v", &l),
            "u30 s10 i58 su40 v42"
        );
    }
}

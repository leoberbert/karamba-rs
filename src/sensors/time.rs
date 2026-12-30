//! `DateSensor` (QDateTime::toString format) and `UptimeSensor`.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tm {
    pub year: i32,
    /// 1..=12
    pub month: u32,
    pub day: u32,
    /// 0 = Sunday
    pub weekday: u32,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
    pub ms: u32,
}

pub fn now() -> Tm {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: plain libc calls with valid out-parameters.
    unsafe {
        libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts);
        libc::localtime_r(&ts.tv_sec, &mut tm);
    }
    Tm {
        year: tm.tm_year + 1900,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        weekday: tm.tm_wday as u32,
        hour: tm.tm_hour as u32,
        min: tm.tm_min as u32,
        sec: tm.tm_sec as u32,
        ms: (ts.tv_nsec / 1_000_000) as u32,
    }
}

pub struct Names {
    pub short_days: [&'static str; 7],
    pub long_days: [&'static str; 7],
    pub short_months: [&'static str; 12],
    pub long_months: [&'static str; 12],
}

pub const EN: Names = Names {
    short_days: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"],
    long_days: [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ],
    short_months: [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
    long_months: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
};

pub const PT: Names = Names {
    short_days: ["dom", "seg", "ter", "qua", "qui", "sex", "sáb"],
    long_days: [
        "domingo",
        "segunda-feira",
        "terça-feira",
        "quarta-feira",
        "quinta-feira",
        "sexta-feira",
        "sábado",
    ],
    short_months: [
        "jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez",
    ],
    long_months: [
        "janeiro",
        "fevereiro",
        "março",
        "abril",
        "maio",
        "junho",
        "julho",
        "agosto",
        "setembro",
        "outubro",
        "novembro",
        "dezembro",
    ],
};

/// Whether LC_ALL / LC_TIME / LANG ask for Portuguese (otherwise English).
pub fn portuguese() -> bool {
    ["LC_ALL", "LC_TIME", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
        .is_some_and(|l| l.starts_with("pt"))
}

/// Day and month names follow LC_ALL / LC_TIME / LANG (Portuguese or English).
pub fn locale_names() -> &'static Names {
    if portuguese() { &PT } else { &EN }
}

/// Qt 4 `QDateTime::toString(format)`.
pub fn qt_format(fmt: &str, t: &Tm, names: &Names) -> String {
    let c: Vec<char> = fmt.chars().collect();
    // 12-hour clock when an AM/PM token appears outside quoted text.
    let twelve = fmt.split('\'').step_by(2).any(|s| s.contains(['a', 'A']));
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        let run = c[i..].iter().take_while(|&&x| x == ch).count();
        let mut used = 1;
        match ch {
            '\'' => {
                // Quoted literal; '' is a single quote.
                if run >= 2 {
                    out.push('\'');
                    used = 2;
                } else {
                    let mut j = i + 1;
                    while j < c.len() {
                        if c[j] == '\'' {
                            if c.get(j + 1) == Some(&'\'') {
                                out.push('\'');
                                j += 2;
                                continue;
                            }
                            break;
                        }
                        out.push(c[j]);
                        j += 1;
                    }
                    used = j + 1 - i;
                }
            }
            'd' => {
                used = run.min(4);
                match used {
                    1 => out.push_str(&t.day.to_string()),
                    2 => out.push_str(&format!("{:02}", t.day)),
                    3 => out.push_str(names.short_days[t.weekday as usize % 7]),
                    _ => out.push_str(names.long_days[t.weekday as usize % 7]),
                }
            }
            'M' => {
                used = run.min(4);
                let m = (t.month as usize + 11) % 12;
                match used {
                    1 => out.push_str(&t.month.to_string()),
                    2 => out.push_str(&format!("{:02}", t.month)),
                    3 => out.push_str(names.short_months[m]),
                    _ => out.push_str(names.long_months[m]),
                }
            }
            'y' if run >= 4 => {
                used = 4;
                out.push_str(&format!("{:04}", t.year));
            }
            'y' if run >= 2 => {
                used = 2;
                out.push_str(&format!("{:02}", t.year.rem_euclid(100)));
            }
            'h' | 'H' | 'm' | 's' => {
                used = run.min(2);
                let v = match ch {
                    'h' if twelve => match t.hour % 12 {
                        0 => 12,
                        h => h,
                    },
                    'h' | 'H' => t.hour,
                    'm' => t.min,
                    _ => t.sec,
                };
                out.push_str(&if used == 2 {
                    format!("{v:02}")
                } else {
                    v.to_string()
                });
            }
            'z' => {
                if run >= 3 {
                    used = 3;
                    out.push_str(&format!("{:03}", t.ms));
                } else {
                    out.push_str(&t.ms.to_string());
                }
            }
            'A' | 'a' => {
                let next = c.get(i + 1).copied();
                used = if next == Some('P') || next == Some('p') {
                    2
                } else {
                    1
                };
                let pm = t.hour >= 12;
                out.push_str(match (ch == 'A', pm) {
                    (true, false) => "AM",
                    (true, true) => "PM",
                    (false, false) => "am",
                    (false, true) => "pm",
                });
            }
            _ => out.push(ch),
        }
        i += used;
    }
    out
}

/// `UptimeSensor::update`: case-sensitive replacements in this order.
pub fn uptime_format(fmt: &str, secs: u64) -> String {
    let fmt = if fmt.is_empty() { "%dd %h:%M" } else { fmt };
    let (days, hours, mins, s) = (
        secs / 86400,
        secs % 86400 / 3600,
        secs % 3600 / 60,
        secs % 60,
    );
    fmt.replace("%d", &days.to_string())
        .replace("%H", &format!("{hours:02}"))
        .replace("%M", &format!("{mins:02}"))
        .replace("%S", &format!("{s:02}"))
        .replace("%h", &hours.to_string())
        .replace("%m", &mins.to_string())
        .replace("%s", &s.to_string())
}

pub fn uptime_secs() -> u64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split(['.', ' ']).next()?.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: Tm = Tm {
        year: 2007,
        month: 3,
        day: 9,
        weekday: 5,
        hour: 14,
        min: 5,
        sec: 7,
        ms: 42,
    };

    #[test]
    fn qt_tokens() {
        assert_eq!(qt_format("hh:mm", &T, &EN), "14:05");
        assert_eq!(qt_format("h:m:s", &T, &EN), "14:5:7");
        assert_eq!(
            qt_format("dddd, d MMMM yyyy", &T, &EN),
            "Friday, 9 March 2007"
        );
        assert_eq!(qt_format("ddd dd/MM/yy", &T, &PT), "sex 09/03/07");
        assert_eq!(qt_format("h:mm AP", &T, &EN), "2:05 PM");
        assert_eq!(qt_format("hh:mm ap", &Tm { hour: 0, ..T }, &EN), "12:05 am");
        assert_eq!(qt_format("ss.zzz z", &T, &EN), "07.042 42");
        assert_eq!(
            qt_format("'Hoje é' dddd 'o''clock' ''", &T, &PT),
            "Hoje é sexta-feira o'clock '"
        );
        assert_eq!(qt_format("MMM y", &T, &EN), "Mar y");
    }

    #[test]
    fn uptime_tokens() {
        let secs = 3 * 86400 + 4 * 3600 + 5 * 60 + 6;
        assert_eq!(uptime_format("", secs), "3d 4:05");
        assert_eq!(uptime_format("%d dias %H:%M:%S", secs), "3 dias 04:05:06");
        assert_eq!(uptime_format("%h h %m m %s s", secs), "4 h 5 m 6 s");
    }
}

//! `NetworkSensor`: /proc/net/dev rates (bytes per millisecond, i.e. kB/s).

use std::time::Instant;

use super::format::apply_ci;

/// The original default on Linux; used when no default route exists.
const FALLBACK_DEVICES: &str = "eth1|eth0";
const NO_DEVICE: &str = "<none>";

/// Counters (rx bytes, tx bytes) for `device` from /proc/net/dev.
pub fn parse_counters(dev: &str, device: &str) -> Option<(u64, u64)> {
    dev.lines().skip(2).find_map(|l| {
        let (name, rest) = l.split_once(':')?;
        if !name.trim().eq_ignore_ascii_case(device) {
            return None;
        }
        let f: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|v| v.parse().ok())
            .collect();
        Some((*f.first()?, *f.get(8)?))
    })
}

/// First interface of a `a|b|c` priority list present in /proc/net/dev.
pub fn pick_device(dev: &str, list: &str) -> Option<String> {
    let names: Vec<&str> = dev
        .lines()
        .skip(2)
        .filter_map(|l| Some(l.split_once(':')?.0.trim()))
        .collect();
    list.split('|')
        .filter(|d| !d.is_empty())
        .find(|d| names.iter().any(|n| n.eq_ignore_ascii_case(d)))
        .map(str::to_string)
}

/// Interface holding the IPv4 default route (/proc/net/route).
pub fn default_route_iface(route: &str) -> Option<String> {
    route.lines().skip(1).find_map(|l| {
        let mut f = l.split_whitespace();
        let iface = f.next()?;
        (f.next()? == "00000000").then(|| iface.to_string())
    })
}

pub fn format(fmt: &str, rx: f64, tx: f64, decimals: i32, device: &str, ip: &str) -> String {
    let fmt = if fmt.is_empty() { "%in" } else { fmt };
    let d = decimals.clamp(0, 16) as usize;
    let n = |v: f64| format!("{v:.d$}");
    apply_ci(
        fmt,
        &[
            ("%inkb", n(rx * 8.0)),
            ("%in", n(rx)),
            ("%outkb", n(tx * 8.0)),
            ("%out", n(tx)),
            ("%dev", device.to_string()),
            ("%ip", ip.to_string()),
        ],
    )
}

/// First address of the interface, preferring IPv4.
fn ip_address(device: &str) -> String {
    let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs allocates a list we free below; we only read it.
    if unsafe { libc::getifaddrs(&mut ifap) } != 0 {
        return String::new();
    }
    let (mut v4, mut v6) = (None, None);
    let mut cur = ifap;
    while !cur.is_null() {
        // SAFETY: `cur` walks the list returned by getifaddrs.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }
        // SAFETY: ifa_name is a NUL-terminated C string.
        let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) };
        if name.to_bytes() != device.as_bytes() {
            continue;
        }
        // SAFETY: the family tag tells which sockaddr variant is behind the pointer.
        unsafe {
            match (*ifa.ifa_addr).sa_family as i32 {
                libc::AF_INET if v4.is_none() => {
                    let a = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    v4 =
                        Some(std::net::Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)).to_string());
                }
                libc::AF_INET6 if v6.is_none() => {
                    let a = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    v6 = Some(std::net::Ipv6Addr::from(a.sin6_addr.s6_addr).to_string());
                }
                _ => {}
            }
        }
    }
    // SAFETY: freeing the list obtained above exactly once.
    unsafe { libc::freeifaddrs(ifap) };
    v4.or(v6).unwrap_or_default()
}

pub struct Network {
    /// Lower-cased DEVICE parameter; empty means "interface of the default route".
    spec: String,
    pub device: String,
    prev: Option<(u64, u64)>,
    last: Instant,
    pub rx: f64,
    pub tx: f64,
    pub ip: String,
}

impl Network {
    pub fn new(spec: &str) -> Self {
        let mut n = Self {
            spec: spec.to_string(),
            device: String::new(),
            prev: None,
            last: Instant::now(),
            rx: 0.0,
            tx: 0.0,
            ip: String::new(),
        };
        n.read();
        n
    }

    /// Reads counters; returns the deltas since the previous read of the same device.
    fn read(&mut self) -> Option<(u64, u64)> {
        let dev = std::fs::read_to_string("/proc/net/dev").unwrap_or_default();
        let list = if self.spec.is_empty() {
            std::fs::read_to_string("/proc/net/route")
                .ok()
                .and_then(|r| default_route_iface(&r))
                .unwrap_or_else(|| FALLBACK_DEVICES.into())
        } else {
            self.spec.clone()
        };
        let device = pick_device(&dev, &list).unwrap_or_else(|| NO_DEVICE.into());
        if device != self.device {
            self.device = device;
            self.prev = None;
        }
        let cur = parse_counters(&dev, &self.device);
        let delta = match (self.prev, cur) {
            (Some(p), Some(c)) => Some((c.0.saturating_sub(p.0), c.1.saturating_sub(p.1))),
            _ => None,
        };
        self.prev = cur;
        self.ip = ip_address(&self.device);
        delta
    }

    pub fn refresh(&mut self) {
        let ms = self.last.elapsed().as_secs_f64() * 1000.0;
        self.last = Instant::now();
        match self.read() {
            Some((rx, tx)) if ms > 0.0 => {
                self.rx = rx as f64 / ms;
                self.tx = tx as f64 / ms;
            }
            _ => (self.rx, self.tx) = (0.0, 0.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV: &str = "Inter-|   Receive                                                |  Transmit\n \
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n    \
lo:  5000      50    0    0    0     0          0         0     5000      50    0    0    0     0       0          0\n\
enp3s0: 123456 1000 0 0 0 0 0 0 654321 900 0 0 0 0 0 0\n  wlan0: 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16\n";

    #[test]
    fn counters_and_device_priority() {
        assert_eq!(parse_counters(DEV, "enp3s0"), Some((123_456, 654_321)));
        assert_eq!(parse_counters(DEV, "WLAN0"), Some((1, 9)));
        assert_eq!(parse_counters(DEV, "eth0"), None);
        assert_eq!(
            pick_device(DEV, "eth1|wlan0|enp3s0").as_deref(),
            Some("wlan0")
        );
        assert_eq!(pick_device(DEV, "eth1|eth0"), None);
    }

    #[test]
    fn default_route() {
        let route =
            "Iface\tDestination\tGateway\nenp3s0\t0010A8C0\t00000000\nwlan0\t00000000\t0100A8C0\n";
        assert_eq!(default_route_iface(route).as_deref(), Some("wlan0"));
        assert_eq!(default_route_iface("Iface\tDestination\n"), None);
    }

    #[test]
    fn rate_tokens() {
        assert_eq!(format("", 1.5, 0.25, 0, "eth0", "10.0.0.1"), "2");
        assert_eq!(
            format("%IN %inkb %out %outkb", 1.5, 0.25, 2, "e", ""),
            "1.50 12.00 0.25 2.00"
        );
        assert_eq!(
            format("%dev: %ip", 0.0, 0.0, 0, "eth0", "10.0.0.1"),
            "eth0: 10.0.0.1"
        );
    }
}

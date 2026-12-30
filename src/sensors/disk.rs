//! `DiskSensor`: same tokens as the original `df` parser, read with statvfs(3).

use std::collections::HashMap;
use std::ffi::CString;

use super::format::apply_ci;

/// Values in 1K blocks, like `df`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiskStats {
    pub total_kb: i64,
    pub used_kb: i64,
    pub free_kb: i64,
    pub pct_used: i32,
}

impl DiskStats {
    /// `df` semantics: used = blocks - bfree, free = bavail, Use% rounded up over used + avail.
    pub fn from_blocks(frsize: u64, blocks: u64, bfree: u64, bavail: u64) -> Self {
        let kb = |n: u64| (n as u128 * frsize as u128 / 1024) as i64;
        let used = kb(blocks.saturating_sub(bfree));
        let free = kb(bavail);
        let denom = used + free;
        let pct_used = if denom == 0 {
            0
        } else {
            ((used * 100 + denom - 1) / denom) as i32
        };
        Self {
            total_kb: kb(blocks),
            used_kb: used,
            free_kb: free,
            pct_used,
        }
    }
}

pub fn statvfs(path: &str) -> DiskStats {
    let Ok(c) = CString::new(path) else {
        return DiskStats::default();
    };
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: valid NUL-terminated path and a properly sized out-parameter.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return DiskStats::default();
    }
    DiskStats::from_blocks(
        s.f_frsize as u64,
        s.f_blocks as u64,
        s.f_bfree as u64,
        s.f_bavail as u64,
    )
}

pub fn format(fmt: &str, d: &DiskStats) -> String {
    let fmt = if fmt.is_empty() { "%u" } else { fmt };
    let gb = |kb: i64| (kb / (1024 * 1024)).to_string();
    apply_ci(
        fmt,
        &[
            ("%fp", (100 - d.pct_used).to_string()),
            ("%fg", gb(d.free_kb)),
            ("%fkb", (d.free_kb * 8).to_string()),
            ("%fk", d.free_kb.to_string()),
            ("%f", (d.free_kb / 1024).to_string()),
            ("%up", d.pct_used.to_string()),
            ("%ug", gb(d.used_kb)),
            ("%ukb", (d.used_kb * 8).to_string()),
            ("%uk", d.used_kb.to_string()),
            ("%u", (d.used_kb / 1024).to_string()),
            ("%tg", gb(d.total_kb)),
            ("%tkb", (d.total_kb * 8).to_string()),
            ("%tk", d.total_kb.to_string()),
            ("%t", (d.total_kb / 1024).to_string()),
        ],
    )
}

/// `DiskSensor::setMaxValue`.
pub fn max_for(fmt: &str, d: &DiskStats) -> i32 {
    if fmt == "%fp" || fmt == "%up" {
        100
    } else {
        (d.total_kb / 1024) as i32
    }
}

#[derive(Default)]
pub struct Disk {
    cache: HashMap<String, DiskStats>,
}

impl Disk {
    pub fn refresh(&mut self) {
        self.cache.clear();
    }

    pub fn stats(&mut self, mountpoint: &str) -> DiskStats {
        *self
            .cache
            .entry(mountpoint.to_string())
            .or_insert_with(|| statvfs(mountpoint))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn df_semantics() {
        // 4K blocks: 1000 total, 400 free, 300 available to users.
        let d = DiskStats::from_blocks(4096, 1000, 400, 300);
        assert_eq!(
            d,
            DiskStats {
                total_kb: 4000,
                used_kb: 2400,
                free_kb: 1200,
                pct_used: 67
            }
        );
    }

    #[test]
    fn tokens() {
        let d = DiskStats {
            total_kb: 3 * 1024 * 1024,
            used_kb: 2 * 1024 * 1024,
            free_kb: 1024 * 1024,
            pct_used: 67,
        };
        assert_eq!(format("", &d), "2048");
        assert_eq!(format("%fp%% %up%", &d), "33%% 67%");
        assert_eq!(format("%fg/%tg GB %fk %f %ug", &d), "1/3 GB 1048576 1024 2");
        assert_eq!(max_for("%up", &d), 100);
        assert_eq!(max_for("%u", &d), 3072);
        assert_eq!(statvfs("/definitely/not/here"), DiskStats::default());
        assert!(statvfs("/").total_kb > 0);
    }
}

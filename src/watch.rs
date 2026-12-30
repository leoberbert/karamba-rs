//! Hot reload: a raw inotify descriptor polled by the event loop (no extra thread).

use std::collections::HashMap;
use std::ffi::{CString, OsStr};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub struct Watcher {
    fd: OwnedFd,
    dirs: HashMap<i32, PathBuf>,
}

impl Watcher {
    pub fn new() -> std::io::Result<Self> {
        // SAFETY: plain syscall; the returned descriptor is owned below.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `fd` is a fresh descriptor we own.
        Ok(Self {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            dirs: HashMap::new(),
        })
    }

    /// Watches a directory: editors usually save by writing a new file and renaming it.
    pub fn watch_dir(&mut self, dir: &Path) {
        if self.dirs.values().any(|d| d == dir) {
            return;
        }
        let Ok(c) = CString::new(dir.as_os_str().as_bytes()) else {
            return;
        };
        let mask = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_CREATE;
        // SAFETY: valid fd and NUL-terminated path.
        let wd = unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), c.as_ptr(), mask) };
        if wd >= 0 {
            self.dirs.insert(wd, dir.to_path_buf());
        }
    }

    /// Drains pending events and returns the changed paths.
    pub fn read(&self) -> Vec<PathBuf> {
        let (fd, dirs) = (&self.fd, &self.dirs);
        let mut out = Vec::new();
        let mut buf = [0u64; 512];
        loop {
            // SAFETY: reading into a properly aligned buffer we own.
            let n = unsafe {
                libc::read(
                    fd.as_raw_fd(),
                    buf.as_mut_ptr().cast(),
                    std::mem::size_of_val(&buf),
                )
            };
            if n <= 0 {
                break;
            }
            // SAFETY: the kernel wrote `n` bytes into `buf`.
            let bytes =
                unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), n as usize) };
            let header = std::mem::size_of::<libc::inotify_event>();
            let mut off = 0;
            while off + header <= bytes.len() {
                // SAFETY: an inotify_event header lies at `off`; read_unaligned avoids alignment issues.
                let ev: libc::inotify_event =
                    unsafe { std::ptr::read_unaligned(bytes[off..].as_ptr().cast()) };
                let name_bytes =
                    &bytes[off + header..(off + header + ev.len as usize).min(bytes.len())];
                let name = name_bytes.split(|&b| b == 0).next().unwrap_or_default();
                if let Some(dir) = dirs.get(&ev.wd) {
                    if !name.is_empty() {
                        out.push(dir.join(OsStr::from_bytes(name)));
                    }
                }
                off += header + ev.len as usize;
            }
        }
        out
    }
}

impl AsFd for Watcher {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_files_written_in_watched_dir() {
        let dir = std::env::temp_dir().join(format!("karamba-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = Watcher::new().unwrap();
        w.watch_dir(&dir);
        std::fs::write(dir.join("a.theme"), "karamba").unwrap();
        let changed = w.read();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(changed.contains(&dir.join("a.theme")), "{changed:?}");
    }
}

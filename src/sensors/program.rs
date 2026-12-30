//! `ProgramSensor` and `TextFileSensor`.

use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// LINE selection (`ProgramSensor::processExited`): 1-based, negative from the end,
/// 0 = whole output. Lines come from splitting on `\n`, so a trailing newline yields
/// a final empty line (which is why themes use `line=-2` for the last real line).
pub fn select_line(output: &str, line: i32) -> String {
    if line == 0 {
        return output.to_string();
    }
    let lines: Vec<&str> = output.split('\n').collect();
    let n = lines.len() as i32;
    let idx = if line > 0 { line - 1 } else { n + line };
    if (0..n).contains(&idx) && line.unsigned_abs() as i32 <= n {
        lines[idx as usize].to_string()
    } else {
        String::new()
    }
}

/// `replaceArgs`: every `%NN` (then `%N`) found while scanning is replaced, in the whole
/// string, by the matching whitespace-separated token of the line (empty if missing).
/// Scanning resumes after the inserted text; the original resumed at the old offset and
/// could skip a token right after a short replacement (`%1%2`).
fn replace_args(format: &mut String, tokens: &[&str], digits: usize) {
    let mut pos = 0;
    loop {
        let b = format.as_bytes();
        let found = (pos..b.len()).find(|&p| {
            b[p] == b'%'
                && p + digits < b.len()
                && b[p + 1..=p + digits].iter().all(u8::is_ascii_digit)
        });
        let Some(p) = found else { break };
        let matched = format[p + 1..=p + digits].to_string();
        let idx = matched.parse::<usize>().unwrap_or(0);
        let replacement = if idx >= 1 {
            tokens.get(idx - 1).copied().unwrap_or("")
        } else {
            ""
        };
        *format = format.replace(&format!("%{matched}"), replacement);
        pos = p + replacement.len();
    }
}

/// FORMAT applied to each line of `value`, joined with `\n` when there are several lines.
pub fn apply_format(value: &str, format: &str) -> String {
    if format.is_empty() {
        return value.to_string();
    }
    let lines: Vec<&str> = value.split('\n').collect();
    let mut out = String::new();
    for line in &lines {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let mut f = format.to_string();
        replace_args(&mut f, &tokens, 2);
        replace_args(&mut f, &tokens, 1);
        out.push_str(&f);
        if lines.len() > 1 {
            out.push('\n');
        }
    }
    out
}

pub fn decode(bytes: Vec<u8>, latin1: bool) -> String {
    if latin1 {
        bytes.iter().map(|&b| b as char).collect()
    } else {
        String::from_utf8(bytes)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }
}

/// Process groups of running commands, killed on shutdown.
pub type Running = Arc<Mutex<HashSet<i32>>>;

/// Runs `sh -c command` in `cwd` on a short-lived thread; `done` gets stdout.
pub fn spawn(
    command: &str,
    cwd: &Path,
    latin1: bool,
    running: &Running,
    done: impl FnOnce(String) + Send + 'static,
) {
    use std::os::unix::process::CommandExt;
    let child = shell(command, cwd)
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn();
    let child = match child {
        Ok(c) => c,
        Err(e) => {
            eprintln!("karamba-rs: cannot run `{command}`: {e}");
            return done(String::new());
        }
    };
    let pgid = child.id() as i32;
    running.lock().unwrap().insert(pgid);
    let running = running.clone();
    let thread = std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let out = child
                .wait_with_output()
                .map(|o| o.stdout)
                .unwrap_or_default();
            running.lock().unwrap().remove(&pgid);
            done(decode(out, latin1));
        });
    if let Err(e) = thread {
        eprintln!("karamba-rs: cannot start thread: {e}");
    }
}

/// `sh -c command` in `cwd` with a clean signal mask: the event loop blocks SIGINT,
/// SIGTERM and SIGHUP for signalfd, and exec would otherwise pass that mask on.
fn shell(command: &str, cwd: &Path) -> Command {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new("/bin/sh");
    c.arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        c.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    c
}

/// Runs a command detached (CLICKAREA `onclick`), reaping it in the background.
pub fn launch(command: &str, cwd: &Path) {
    let child = shell(command, cwd).spawn();
    match child {
        Ok(mut c) => {
            let _ = std::thread::Builder::new()
                .stack_size(32 * 1024)
                .spawn(move || c.wait());
        }
        Err(e) => eprintln!("karamba-rs: cannot run `{command}`: {e}"),
    }
}

pub fn kill_all(running: &Running) {
    for pgid in running.lock().unwrap().drain() {
        // SAFETY: signalling a process group we created.
        unsafe { libc::kill(-pgid, libc::SIGTERM) };
    }
}

/// TEXTFILE line selection: out of range leaves the meter untouched; 0 = every line + `\n`.
pub fn textfile_value(lines: &[String], line: i32) -> Option<String> {
    let n = lines.len() as i32;
    match line {
        0 => Some(lines.iter().map(|l| format!("{l}\n")).collect()),
        l if l >= 1 && l <= n => Some(lines[(l - 1) as usize].clone()),
        l if l < 0 && -l <= n => Some(lines[(n + l) as usize].clone()),
        _ => None,
    }
}

/// Text of every `<tag>` element, in document order.
fn xml_elements(xml: &str, tag: &str) -> Vec<String> {
    let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        // Skip tags that merely share the prefix (<titleX>).
        if !after.starts_with(['>', ' ', '\t', '\n', '\r']) {
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else { break };
        let body = &after[gt + 1..];
        let Some(end) = body.find(&close) else { break };
        let text = body[..end].trim();
        let text = text
            .strip_prefix("<![CDATA[")
            .and_then(|t| t.strip_suffix("]]>"))
            .unwrap_or(text);
        out.push(
            text.replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&"),
        );
        rest = &body[end + close.len()..];
    }
    out
}

/// RDF mode: alternating title and link lines.
pub fn rdf_lines(xml: &str) -> Vec<String> {
    let titles = xml_elements(xml, "title");
    let links = xml_elements(xml, "link");
    titles
        .into_iter()
        .enumerate()
        .flat_map(|(i, t)| [t, links.get(i).cloned().unwrap_or_default()])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_selection_keeps_trailing_empty_line() {
        let out = "a b\nc d\n";
        assert_eq!(select_line(out, 0), out);
        assert_eq!(select_line(out, 1), "a b");
        assert_eq!(select_line(out, -1), "");
        assert_eq!(select_line(out, -2), "c d");
        assert_eq!(select_line(out, 4), "");
        assert_eq!(select_line(out, -4), "");
    }

    #[test]
    fn format_tokens() {
        // From the original examples/namedProgramSensor theme.
        assert_eq!(
            apply_format("1 2 3 4 5", "1:%1 2:%2 3:%3 4:%4 5:%5 6:%6"),
            "1:1 2:2 3:3 4:4 5:5 6:"
        );
        let eth = "eth0  10 20 30 40 50 60 70 80 90 100";
        assert_eq!(
            apply_format(eth, "%1 rx: %2 tx: %10 %11"),
            "eth0 rx: 10 tx: 90 100"
        );
        assert_eq!(apply_format("a b\nc d", "[%2]"), "[b]\n[d]\n");
        assert_eq!(apply_format("x", ""), "x");
        assert_eq!(apply_format("x", "%0|%1"), "|x");
    }

    #[test]
    fn textfile_and_rdf() {
        let lines: Vec<String> = ["one", "two"].map(String::from).to_vec();
        assert_eq!(textfile_value(&lines, 0).as_deref(), Some("one\ntwo\n"));
        assert_eq!(textfile_value(&lines, -1).as_deref(), Some("two"));
        assert_eq!(textfile_value(&lines, 3), None);
        let xml = "<rdf><channel><title>Site</title><link>http://a</link></channel>\
                   <item><title><![CDATA[News & more]]></title><link>http://b?x=1&amp;y=2</link></item></rdf>";
        assert_eq!(
            rdf_lines(xml),
            vec!["Site", "http://a", "News & more", "http://b?x=1&y=2"]
        );
    }

    #[test]
    fn spawn_runs_in_cwd_and_reports_stdout() {
        let running = Running::default();
        let (tx, rx) = std::sync::mpsc::channel();
        spawn(
            "pwd; printf 'x y'",
            Path::new("/tmp"),
            false,
            &running,
            move |s| tx.send(s).unwrap(),
        );
        let out = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(out, "/tmp\nx y");
        assert!(running.lock().unwrap().is_empty());
    }
}

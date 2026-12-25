//! Everything vcc says on the terminal. Text is the same with and without colour;
//! colour and the progress line only appear when a person is watching.
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const BOLD: &str = "1";
pub const DIM: &str = "2";
pub const RED: &str = "1;31";
pub const GREEN: &str = "1;32";
pub const YELLOW: &str = "1;33";
pub const CYAN: &str = "1;36";

fn wanted(terminal: bool) -> bool {
    terminal && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty()) && std::env::var_os("TERM").is_none_or(|t| t != "dumb")
}
static ERR: LazyLock<bool> = LazyLock::new(|| wanted(std::io::stderr().is_terminal()));
static OUT: LazyLock<bool> = LazyLock::new(|| wanted(std::io::stdout().is_terminal()));

fn style(on: bool, code: &str, text: &str) -> String {
    if on && !text.is_empty() { format!("\x1b[{code}m{text}\x1b[0m") } else { text.into() }
}
/// Styled text for stderr.
pub fn err(code: &str, text: &str) -> String {
    style(*ERR, code, text)
}
/// Styled text for stdout.
pub fn out(code: &str, text: &str) -> String {
    style(*OUT, code, text)
}

/// With --json nothing goes to stderr, and messages wait here for the report.
static JSON: AtomicBool = AtomicBool::new(false);
static MESSAGES: Mutex<Vec<(&str, String)>> = Mutex::new(vec![]);

pub fn use_json() {
    JSON.store(true, Relaxed);
}
static LOG: AtomicBool = AtomicBool::new(false);

/// Log lines take the place of the progress line.
pub fn use_log() {
    LOG.store(true, Relaxed);
}
/// Whether stderr takes colours.
pub fn colored() -> bool {
    *ERR
}
fn json_only() -> bool {
    JSON.load(Relaxed)
}

/// Keeps messages and the progress line from mixing.
static LINE: Mutex<()> = Mutex::new(());

/// Print to stderr, above the progress line if there is one.
pub fn say(text: &str) {
    if json_only() {
        return;
    }
    let _guard = LINE.lock().unwrap();
    let clear = if *ERR { "\r\x1b[K" } else { "" };
    let _ = std::io::stderr().write_all(format!("{clear}{text}\n").as_bytes());
}

pub fn warn(message: &str) {
    report("warning", message);
}
pub fn error(message: &str) {
    report("error", message);
}
fn report(kind: &'static str, message: &str) {
    if json_only() {
        MESSAGES.lock().unwrap().push((kind, message.into()));
    } else {
        say(&diagnostic(kind, message));
    }
}

/// `file:12: error: text` -> file:12, error, text
fn located(line: &str) -> Option<(&str, &str, &str)> {
    let (place, kind, rest) = ["error", "Error", "warning"].iter().find_map(|k| line.split_once(&format!(": {k}: ")).map(|(a, b)| (a, *k, b)))?;
    place.rsplit_once(':')?.1.parse::<u32>().ok()?;
    Some((place, kind, rest))
}

/// All errors or warnings so far. Lines without a place of their own explain the one before.
pub fn messages(kind: &str) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for (_, text) in MESSAGES.lock().unwrap().iter().filter(|m| m.0 == kind) {
        for (i, line) in text.lines().enumerate() {
            if let Some((file, number)) = located(line).and_then(|l| l.0.rsplit_once(':')) {
                out.push(json!({"file": file, "line": number.parse::<u32>().unwrap(), "message": located(line).unwrap().2}));
            } else if i == 0 {
                out.push(json!({"message": line}));
            } else if let Some(last) = out.last_mut() {
                let details = last["details"].as_str().map_or(String::new(), |d| format!("{d}\n"));
                last["details"] = format!("{details}{line}").into();
            }
        }
    }
    out
}

/// Messages about a place in a file speak for themselves, others get `vcc: error:`.
fn diagnostic(kind: &str, message: &str) -> String {
    let color = |k: &str| if k.eq_ignore_ascii_case("warning") { YELLOW } else { RED };
    let mut lines = vec![];
    for (i, line) in message.lines().enumerate() {
        let caret = !line.trim().is_empty() && line.trim().starts_with('^') && line.trim().chars().all(|c| matches!(c, '^' | '~'));
        lines.push(match located(line) {
            Some((place, kind, rest)) => format!("{} {} {}", err(BOLD, &format!("{place}:")), err(color(kind), &format!("{kind}:")), err(BOLD, rest)),
            None if i == 0 => format!("{} {} {line}", err(BOLD, "vcc:"), err(color(kind), &format!("{kind}:"))),
            None if caret => err(color(kind), line),
            None => line.into(),
        });
    }
    lines.join("\n")
}

/// Highlight the `===== title =====` and `----- role -----` lines of a longer text.
pub fn headings(text: &str, style: impl Fn(&str, &str) -> String) -> String {
    let paint = |l: &str| match () {
        _ if l.starts_with("===== ") && l.ends_with(" =====") => style(CYAN, l),
        _ if l.starts_with("----- ") && l.ends_with(" -----") => style(YELLOW, l),
        _ => l.into(),
    };
    text.lines().map(paint).collect::<Vec<_>>().join("\n")
}

/// Dollars: two digits are enough from a cent upwards.
pub fn money(x: f64) -> String {
    match x {
        0.0 => "$0".into(),
        x if x < 0.01 => format!("${x:.5}"),
        x => format!("${x:.2}"),
    }
}

/// 16265 -> 16.3k
pub fn short(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1000..=999_949 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

pub fn count(n: usize, thing: &str) -> String {
    format!("{n} {thing}{}", if n == 1 { "" } else { "s" })
}

/// One line that shows what is being waited for.
pub struct Progress {
    what: String,
    total: usize,
    start: Instant,
    /// Finished jobs, the names of the running ones, and whether all is over.
    state: Mutex<(usize, BTreeSet<String>, bool)>,
    over: Condvar,
}

impl Progress {
    /// Show progress while `f` runs.
    pub fn during<T>(what: &str, total: usize, f: impl FnOnce(&Progress) -> T) -> T {
        let p = Progress { what: what.into(), total, start: Instant::now(), state: Default::default(), over: Condvar::new() };
        if !*ERR || total == 0 || json_only() || LOG.load(Relaxed) {
            return f(&p);
        }
        std::thread::scope(|s| {
            s.spawn(|| p.draw());
            // Also on panic, or the drawing thread would never end.
            struct Stop<'a>(&'a Progress);
            impl Drop for Stop<'_> {
                fn drop(&mut self) {
                    self.0.state.lock().unwrap_or_else(|e| e.into_inner()).2 = true;
                    self.0.over.notify_all();
                }
            }
            let _stop = Stop(&p);
            f(&p)
        })
    }

    pub fn begin(&self, name: &str) {
        self.state.lock().unwrap().1.insert(name.into());
    }
    pub fn end(&self, name: &str) {
        let mut s = self.state.lock().unwrap();
        s.1.remove(name);
        s.0 += 1;
    }

    fn draw(&self) {
        let mut state = self.state.lock().unwrap();
        for frame in "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".chars().cycle() {
            let (done, running, over) = &*state;
            let text = if *over {
                "\r\x1b[K".into()
            } else {
                let names: Vec<&str> = running.iter().map(|s| s.as_str()).collect();
                let line = format!(
                    "{} {} {}  {}  {}",
                    err(CYAN, &frame.to_string()),
                    self.what,
                    err(BOLD, &format!("{done}/{}", self.total)),
                    err(DIM, &format!("{:.0}s", self.start.elapsed().as_secs_f64())),
                    err(DIM, &names.join(", "))
                );
                // Without automatic line breaks the terminal cuts the line at its edge.
                format!("\r\x1b[?7l{line}\x1b[K\x1b[?7h")
            };
            let over = *over;
            {
                let _guard = LINE.lock().unwrap();
                let _ = std::io::stderr().write_all(text.as_bytes());
            }
            if over {
                return;
            }
            state = self.over.wait_timeout(state, Duration::from_millis(100)).unwrap().0;
        }
    }
}

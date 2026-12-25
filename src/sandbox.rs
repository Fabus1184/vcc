//! Runs `--test` commands on programs nobody has checked yet: no network, no
//! home directory, the current directory read-only, limited time and memory.
use std::path::{Path, PathBuf};
use std::process::Command;

type Res<T> = Result<T, String>;

const SECONDS: &str = "10";
const REPORT: usize = 4000;

/// A private directory that is removed again.
struct Temp(PathBuf);
impl Temp {
    fn new() -> Res<Temp> {
        use std::os::unix::fs::DirBuilderExt;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let d = std::env::temp_dir().join(format!("vcc-{}-{nanos}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        Ok(Temp(d))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run a shell command with the program as $PROG. `Ok(None)` means it passed,
/// `Ok(Some(report))` that it failed, `Err` that it could not be run at all.
pub fn test(command: &str, exe: &[u8]) -> Res<Option<String>> {
    let cwd = std::env::current_dir().and_then(|d| d.canonicalize()).map_err(|e| format!("current directory: {e}"))?;
    let home = std::env::var_os("HOME").and_then(|h| Path::new(&h).canonicalize().ok());
    if home.is_some_and(|h| h.starts_with(&cwd)) {
        return Err("--test shows the current directory to the program, so it does not run in your home directory or above it".into());
    }
    let tmp = Temp::new()?;
    let (prog, log) = (tmp.0.join("prog"), tmp.0.join("log"));
    crate::write_exe(&prog, exe)?;
    let out = std::fs::File::create(&log).map_err(|e| e.to_string())?;
    let err = out.try_clone().map_err(|e| e.to_string())?;

    let mut c = Command::new("timeout");
    c.args(["-k", "1", SECONDS, "prlimit", "--as=4000000000", "--cpu=10", "--fsize=10000000", "--core=0"]);
    c.args(["bwrap", "--unshare-all", "--die-with-parent", "--new-session", "--clearenv", "--ro-bind", "/usr", "/usr"]);
    for d in ["/bin", "/sbin", "/lib", "/lib64"] {
        match std::fs::read_link(d) {
            Ok(to) => c.arg("--symlink").arg(to).arg(d),
            Err(_) if Path::new(d).is_dir() => c.args(["--ro-bind", d, d]),
            Err(_) => &mut c,
        };
    }
    c.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]);
    c.arg("--ro-bind").arg(&cwd).arg(&cwd);
    // The program's output goes to the model, so keep the API key out of its reach.
    let mut keys: Vec<_> = [&cwd, &crate::llm::home()].iter().filter_map(|d| d.join(".env").canonicalize().ok()).filter(|k| k.starts_with(&cwd)).collect();
    keys.dedup();
    for key in keys {
        c.arg("--ro-bind").arg("/dev/null").arg(key);
    }
    c.arg("--ro-bind").arg(&prog).arg("/prog").arg("--chdir").arg(&cwd);
    c.args(["--setenv", "PROG", "/prog", "--setenv", "PATH", "/usr/bin:/bin", "--setenv", "HOME", "/tmp", "--setenv", "LC_ALL", "C.UTF-8"]);
    // The marker tells a failing test from a sandbox that did not start.
    c.args(["sh", "-c", "echo started; exec 2>&1; eval \"$1\"", "sh", command]);
    let status = c.stdin(std::process::Stdio::null()).stdout(out).stderr(err).status().map_err(|e| format!("--test needs timeout, prlimit and bwrap: {e}"))?;

    let text = String::from_utf8_lossy(&std::fs::read(&log).map_err(|e| e.to_string())?).into_owned();
    let Some(text) = text.strip_prefix("started\n") else {
        return Err(format!("the --test sandbox did not start (it needs prlimit and bwrap): {}", text.trim()));
    };
    let outcome = match status.code() {
        Some(0) => return Ok(None),
        Some(124 | 137) => format!("did not finish within {SECONDS} seconds"),
        Some(n) if n > 128 => match n - 128 {
            4 => "died with SIGILL (illegal instruction)".into(),
            6 => "died with SIGABRT".into(),
            7 => "died with SIGBUS".into(),
            8 => "died with SIGFPE (bad integer division)".into(),
            11 => "died with SIGSEGV (bad memory access, often a misaligned stack at a call)".into(),
            25 => "wrote too much output".into(),
            s => format!("died with signal {s}"),
        },
        Some(n) => format!("exited with code {n}"),
        None => "was killed".into(),
    };
    // Keep the beginning and the end of long output.
    let chars: Vec<char> = text.trim_end().chars().collect();
    let output: String = if chars.len() > REPORT {
        chars[..REPORT / 2].iter().chain(&['\n', '[', '.', '.', '.', ']', '\n']).chain(&chars[chars.len() - REPORT / 2..]).collect()
    } else {
        chars.iter().collect()
    };
    Ok(Some(format!("$ {command}\n{output}\nThe test {outcome}.")))
}

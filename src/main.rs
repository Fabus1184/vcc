//! vcc, the vibe C compiler: our own preprocessor, type checker, assembler and
//! linker, with a language model where the code generator should be.
mod asm;
mod cc;
mod elf;
mod insn;
mod job;
mod link;
mod llm;
mod pp;
mod sandbox;
mod types;
mod ui;

use job::Job;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

type Res<T> = Result<T, String>;

const HELP: &str = "usage: vcc [options] file...
  files: .c is vibed, .s is assembled, .o is linked
  -o FILE       output file
  -E            preprocess only
  -S            stop after vibing, write assembly
  -c            stop after assembling, write objects
  -D N[=V] -U N -I DIR -l LIB
  --test CMD    run a shell command on the finished program ($PROG), sandboxed;
                if it fails, its output goes back to the model
  -v            show the errors that are sent back to the model
  --prompts     show what the model would be asked, without asking it
  --cache       reuse functions accepted in earlier --cache builds, and keep new ones
  --chat        show the exact conversation with the model
  --model ID    OpenRouter model (or $VCC_MODEL)
  --effort E    how hard the model thinks: none, low (default), medium, high
  --costs       show what all model calls so far have cost
  -O*, -g, -W*, -std=* are accepted and ignored";

/// Rounds of feedback from --test.
const TEST_ROUNDS: u32 = 3;

#[derive(Default)]
struct Opts {
    files: Vec<String>,
    output: Option<PathBuf>,
    /// The stage to stop after: 'E', 'S', 'c' or None.
    stop: Option<char>,
    defs: Vec<String>,
    dirs: Vec<PathBuf>,
    libs: Vec<String>,
    verbose: bool,
    chat: bool,
    prompts: bool,
    cache: bool,
    test: Option<String>,
    model: String,
    effort: String,
}

fn parse_args() -> Res<Option<Opts>> {
    let mut o = Opts { model: std::env::var("VCC_MODEL").unwrap_or(llm::MODEL.into()), effort: "low".into(), ..Default::default() };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |joined: &str| if joined.is_empty() { args.next().ok_or(format!("{a} needs a value")) } else { Ok(joined.to_string()) };
        match a.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(None);
            }
            "--costs" => {
                print!("{}", llm::overview());
                return Ok(None);
            }
            "-E" | "-S" | "-c" => o.stop = a.chars().nth(1),
            "-v" => o.verbose = true,
            "--chat" => o.chat = true,
            "--prompts" => o.prompts = true,
            "--cache" => o.cache = true,
            "--test" => o.test = Some(value("")?),
            "--model" => o.model = value("")?,
            "--effort" => {
                o.effort = value("")?;
                if !["none", "low", "medium", "high"].contains(&o.effort.as_str()) {
                    return Err("--effort must be none, low, medium or high".into());
                }
            }
            _ if a.starts_with("-o") => o.output = Some(value(&a[2..])?.into()),
            _ if a.starts_with("-D") => o.defs.push(format!("D{}", value(&a[2..])?)),
            _ if a.starts_with("-U") => o.defs.push(format!("U{}", value(&a[2..])?)),
            _ if a.starts_with("-I") => o.dirs.push(value(&a[2..])?.into()),
            _ if a.starts_with("-l") => o.libs.push(value(&a[2..])?),
            _ if a.starts_with("-O") || a.starts_with("-g") || a.starts_with("-W") || a.starts_with("-std=") => {}
            _ if a.starts_with('-') => return Err(format!("unknown option {a}")),
            _ => o.files.push(a),
        }
    }
    if o.files.is_empty() {
        return Err("no input files (try --help)".into());
    }
    for f in &o.files {
        if !Path::new(f).is_file() {
            return Err(format!("{f}: no such file"));
        }
        if ![".c", ".s", ".o"].iter().any(|e| f.ends_with(e)) {
            return Err(format!("{f}: only .c, .s and .o files are supported"));
        }
        let same = |out: &PathBuf| out.canonicalize().is_ok_and(|a| Path::new(f).canonicalize().is_ok_and(|b| a == b));
        if o.output.as_ref().is_some_and(same) {
            return Err(format!("the output would overwrite {f}"));
        }
    }
    if o.stop.is_some() && o.output.is_some() && o.files.len() > 1 {
        return Err("-o with -E, -S or -c needs exactly one input file".into());
    }
    if o.stop.is_some() && o.test.is_some() {
        return Err("--test needs a finished program, so it does not go with -E, -S or -c".into());
    }
    Ok(Some(o))
}

fn write(path: &Path, data: &[u8]) -> Res<()> {
    std::fs::write(path, data).map_err(|e| format!("{}: {e}", path.display()))
}

fn write_exe(path: &Path, data: &[u8]) -> Res<()> {
    use std::os::unix::fs::PermissionsExt;
    // Replace rather than overwrite, in case the old program is running.
    if path.is_file() {
        std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    write(path, data)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())
}

/// A C file: its data and the range of its functions in the job list.
struct Unit {
    file: String,
    data: String,
    jobs: std::ops::Range<usize>,
}

impl Unit {
    fn asm(&self, jobs: &[Job]) -> String {
        let functions: String = jobs[self.jobs.clone()].iter().map(|j| j.asm.as_str()).collect();
        format!("{}{functions}\n    .section .note.GNU-stack,\"\",@progbits\n", self.data)
    }
}

fn file_name(f: &str, ext: &str) -> PathBuf {
    Path::new(Path::new(f).file_name().unwrap_or_default()).with_extension(ext)
}

fn build(o: &Opts, units: &mut Vec<Unit>, jobs: &mut Vec<Job>) -> Res<()> {
    // Everything that can go wrong for free goes first.
    for f in o.files.iter().filter(|f| f.ends_with(".c")) {
        let pp = pp::preprocess(Path::new(f), &o.dirs, &o.defs)?;
        pp.warnings.iter().for_each(|w| ui::warn(w));
        if o.stop == Some('E') {
            match &o.output {
                Some(p) => write(p, pp.text.as_bytes())?,
                None => print!("{}", pp.text),
            }
            continue;
        }
        let module = cc::compile(pp.tokens)?;
        module.warnings.iter().for_each(|w| ui::warn(w));
        let first = jobs.len();
        for task in module.funcs {
            if o.prompts {
                println!("{}\n", ui::headings(&format!("===== {f}: {} =====\n{}", task.name, task.prompt), ui::out));
                continue;
            }
            let chat = llm::Chat {
                model: o.model.clone(),
                effort: o.effort.clone(),
                key: llm::api_key()?,
                file: format!("{f}:{}", task.name),
                messages: vec![],
                thoughts: vec![],
                usage: Default::default(),
            };
            jobs.push(Job::new(f, task, chat, o.verbose));
        }
        units.push(Unit { file: f.clone(), data: module.data, jobs: first..jobs.len() });
    }
    if o.stop == Some('E') || o.prompts {
        return Ok(());
    }

    job::each("vibing", jobs, |j| j.start(o.cache))?;
    let output = |f: &str, ext: &str| o.output.clone().unwrap_or_else(|| file_name(f, ext));
    if o.stop == Some('S') {
        for u in units.iter() {
            write(&output(&u.file, "s"), u.asm(jobs).as_bytes())?;
        }
    } else if o.stop == Some('c') {
        for (f, obj) in o.files.iter().zip(objects(o, units, jobs)?).filter(|(f, _)| !f.ends_with(".o")) {
            write(&output(f, "o"), &elf::write_obj(&obj))?;
        }
    } else {
        let exe = link_and_test(o, units, jobs)?;
        write_exe(&o.output.clone().unwrap_or("a.out".into()), &exe)?;
    }
    if o.cache {
        jobs.iter().for_each(|j| j.remember());
    }
    Ok(())
}

/// Objects for all input files, in command line order.
fn objects(o: &Opts, units: &[Unit], jobs: &[Job]) -> Res<Vec<elf::Obj>> {
    let one = |f: &String| {
        let read = || std::fs::read(f).map_err(|e| format!("{f}: {e}"));
        if f.ends_with(".c") {
            let u = units.iter().find(|u| u.file == *f).unwrap();
            asm::assemble(&file_name(f, "s").to_string_lossy(), &u.asm(jobs)).map_err(|e| format!("internal error: {e}"))
        } else if f.ends_with(".s") {
            asm::assemble(f, &String::from_utf8_lossy(&read()?))
        } else {
            elf::read_obj(f, &read()?).map_err(|e| format!("{f}: {e}"))
        }
    };
    o.files.iter().map(one).collect()
}

fn link_and_test(o: &Opts, units: &[Unit], jobs: &mut [Job]) -> Res<Vec<u8>> {
    let mut libs = o.libs.iter().filter(|l| *l != "c").map(|l| link::load_lib(l)).collect::<Res<Vec<_>>>()?;
    libs.push(link::load_lib("c")?);
    let mut round = 0;
    loop {
        let objs = objects(o, units, jobs)?;
        let exe = link::link(&objs, &libs).map_err(|e| e.message(&objs))?;
        let Some(report) = o.test.as_ref().map(|t| ui::Progress::during("testing", 1, |_| sandbox::test(t, &exe))).transpose()?.flatten() else { return Ok(exe) };
        // Whatever is cached for these functions is under suspicion now.
        if o.cache {
            jobs.iter().for_each(|j| j.forget());
        }
        let before: Vec<String> = jobs.iter().map(|j| j.asm.clone()).collect();
        if jobs.is_empty() || round == TEST_ROUNDS {
            return Err(format!("the test still fails after {round} rounds of corrections:\n{report}"));
        }
        round += 1;
        job::each("fixing", jobs, |j| j.reconsider(&report))?;
        if jobs.iter().zip(&before).all(|(j, b)| j.asm == *b) {
            let blame: String = jobs.iter().filter_map(|j| Some(format!("\nfunction `{}': the model blames the C source: {}", j.task.name, j.blames_source.as_ref()?))).collect();
            return Err(format!("the test fails, but the model stands by every function:\n{report}{blame}"));
        }
    }
}

fn main() -> ExitCode {
    let o = match parse_args() {
        Ok(Some(o)) => o,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            ui::error(&e);
            return ExitCode::from(2);
        }
    };
    let start = std::time::Instant::now();
    let (mut units, mut jobs) = (vec![], vec![]);
    let result = build(&o, &mut units, &mut jobs);
    if o.chat {
        jobs.iter().for_each(|j| ui::say(&ui::headings(&format!("===== {}: {} =====\n{}", j.file, j.task.name, j.chat.transcript()), ui::err)));
    }
    if let Err(e) = &result {
        ui::error(e);
    }
    let mut sum = llm::Usage::default();
    jobs.iter().for_each(|j| sum += j.chat.usage);
    let time = format!("{:.1}s", start.elapsed().as_secs_f64());
    let mut details = vec![];
    if result.is_err() {
        details.push(format!("failed after {time} and {}", ui::money(sum.cost)));
    } else if !jobs.is_empty() {
        let cached = if o.cache { format!(" ({} cached)", jobs.iter().filter(|j| j.cached).count()) } else { String::new() };
        let tested = if o.test.is_some() { format!(", {}", ui::err(ui::GREEN, "test passed")) } else { String::new() };
        let (from, to) = names(&o, &units);
        ui::say(&format!(
            "✨ {} {} {}  {}{cached} in {time} for {}{tested}",
            ui::err(ui::BOLD, &from),
            ui::err(ui::DIM, "→"),
            ui::err(ui::GREEN, &to),
            ui::count(jobs.len(), "function"),
            ui::money(sum.cost)
        ));
    }
    if sum.calls > 0 {
        details.push(ui::count(sum.calls as usize, "model call"));
        details.push(format!("{} tokens in, {} out", ui::short(sum.tokens_in), ui::short(sum.tokens_out)));
        details.push(format!("{} spent so far", ui::money(llm::total().cost)));
        ui::say(&ui::err(ui::DIM, &format!("   {}", details.join(" · "))));
    }
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// What was compiled into what, for the summary.
fn names(o: &Opts, units: &[Unit]) -> (String, String) {
    let from = if units.len() > 3 { ui::count(units.len(), "file") } else { units.iter().map(|u| u.file.as_str()).collect::<Vec<_>>().join(", ") };
    let to = match (&o.output, o.stop) {
        (Some(p), _) => p.display().to_string(),
        (None, None) => "a.out".into(),
        (None, Some(ext)) => {
            let ext = if ext == 'S' { "s" } else { "o" };
            if units.len() == 1 { file_name(&units[0].file, ext).display().to_string() } else { format!("*.{ext}") }
        }
    };
    (from, to)
}

//! vcc, the vibe C compiler: our own preprocessor, type checker, assembler and
//! linker, with a language model where the code generator should be.
mod asm;
mod cc;
mod elf;
mod f80;
mod flow;
mod insn;
mod job;
mod link;
mod llm;
mod low;
mod pp;
mod raw;
mod sandbox;
mod types;
mod ui;

use job::Job;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use tracing::{debug, info, info_span, trace, warn};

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
  --low         show the low-level C it gets to read
  --yolo        no proofreading: cheaper, faster, wronger
  --raw         no assembler: the model writes the machine code itself, byte by byte
  --cache       reuse functions accepted in earlier --cache builds, and keep new ones
  --chat        show the exact conversation with the model
  --model ID    OpenRouter model, or claude-... from Anthropic (or $VCC_MODEL)
  --proofreader ID
                another model for proofreading, with at least medium
                effort (or $VCC_PROOFREADER)
  --fallback ID another model for functions the model refuses to compile
                (or $VCC_FALLBACK)
  --effort E    how hard the model thinks: none, low (default), medium, high
  --json        report on stdout as JSON, for other tools
  -O LEVEL      passed on to the model: -O0 (default), -O1, -O2, -O3, -Os, ...
  $VCC_LOG      write a log to stderr: info, debug, trace, or filters
  -g, -W*, -std=* are accepted and ignored";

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
    json: bool,
    prompts: bool,
    low: bool,
    cache: bool,
    yolo: bool,
    raw: bool,
    proofreader: Option<String>,
    fallback: Option<String>,
    test: Option<String>,
    model: String,
    effort: String,
    /// The -O flag as given.
    level: String,
}

fn parse_args() -> Res<Option<Opts>> {
    let model = |name: &str| std::env::var(name).ok().filter(|m| !m.is_empty());
    let mut o = Opts { proofreader: model("VCC_PROOFREADER"), fallback: model("VCC_FALLBACK"), model: std::env::var("VCC_MODEL").unwrap_or(llm::MODEL.into()), effort: "low".into(), level: "-O0".into(), ..Default::default() };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = |joined: &str| if joined.is_empty() { args.next().ok_or(format!("{a} needs a value")) } else { Ok(joined.to_string()) };
        match a.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(None);
            }
            "--json" => o.json = true,
            "-E" | "-S" | "-c" => o.stop = a.chars().nth(1),
            "-v" => o.verbose = true,
            "--chat" => o.chat = true,
            "--prompts" => o.prompts = true,
            "--low" => o.low = true,
            "--yolo" => o.yolo = true,
            "--raw" => o.raw = true,
            "--proofreader" => o.proofreader = Some(value("")?),
            "--fallback" => o.fallback = Some(value("")?),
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
            "-O" => o.level = "-O1".into(),
            "-O0" | "-O1" | "-O2" | "-O3" | "-Os" | "-Oz" | "-Og" | "-Ofast" => o.level = a,
            _ if a.starts_with("-g") || a.starts_with("-W") || a.starts_with("-std=") => {}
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
    if o.json && (o.stop == Some('E') || o.prompts || o.low) {
        return Err("--json does not go with -E, --low or --prompts".into());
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
        let tokens = pp.tokens.len();
        let proofreader = (!o.yolo).then(|| o.proofreader.clone().unwrap_or(o.model.clone()));
        let module = cc::compile(pp.tokens)?;
        debug!(file = f, tokens, functions = module.funcs.len(), "type-checked");
        if o.low {
            print!("{}", module.low);
            continue;
        }
        module.warnings.iter().for_each(|w| ui::warn(w));
        let first = jobs.len();
        for mut task in module.funcs {
            task.prompt += &format!("\nOptimisation level: {}\n", o.level);
            if o.prompts {
                println!("{}\n", ui::headings(&format!("===== {f}: {} =====\n{}", task.name, task.prompt), ui::out));
                continue;
            }
            let chat = llm::Chat {
                model: o.model.clone(),
                effort: o.effort.clone(),
                key: {
                    // Better a missing key now than in the middle of the build.
                    for m in proofreader.iter().chain(&o.fallback) {
                        llm::api_key(m)?;
                    }
                    llm::api_key(&o.model)?
                },
                messages: vec![],
                thoughts: vec![],
                usage: Default::default(),
                budget: llm::budget(task.lines),
                hasty: false,
            };
            jobs.push(Job::new(f, task, chat, o.verbose, proofreader.clone(), o.fallback.clone(), o.raw));
        }
        units.push(Unit { file: f.clone(), data: module.data, jobs: first..jobs.len() });
    }
    if o.stop == Some('E') || o.prompts || o.low {
        return Ok(());
    }

    let vibed = job::each("vibing", jobs, |j| j.start(o.cache));
    if o.cache && vibed.is_err() {
        // The next build need not pay for the good ones again.
        jobs.iter().for_each(|j| j.remember());
    }
    vibed?;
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
        debug!(objects = objs.len(), libraries = libs.len(), bytes = exe.len(), "linked");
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
        warn!(round, "the test failed");
        trace!("{report}");
        job::each("fixing", jobs, |j| j.reconsider(&report))?;
        if jobs.iter().zip(&before).all(|(j, b)| j.asm == *b) {
            let blame: String = jobs.iter().filter_map(|j| Some(format!("\nfunction `{}': the model blames the C source: {}", j.task.name, j.blames_source.as_ref()?))).collect();
            return Err(format!("the test fails, but the model stands by every function:\n{report}{blame}"));
        }
    }
}

/// $VCC_LOG switches the log on: a level, or filters like vcc::llm=trace,vcc=info.
fn start_log() {
    let Some(filter) = std::env::var("VCC_LOG").ok().filter(|f| !f.is_empty()) else { return };
    match tracing_subscriber::EnvFilter::try_new(&filter) {
        Ok(f) => {
            let format = tracing_subscriber::fmt().with_env_filter(f).with_writer(std::io::stderr).with_ansi(ui::colored());
            format.with_timer(tracing_subscriber::fmt::time::uptime()).init();
            ui::use_log();
        }
        Err(e) => ui::warn(&format!("VCC_LOG={filter}: {e}")),
    }
}

fn main() -> ExitCode {
    llm::load_dotenv();
    start_log();
    // Known early, so that wrong options are reported as JSON as well.
    let json = std::env::args().any(|a| a == "--json");
    if json {
        ui::use_json();
    }
    let o = match parse_args() {
        Ok(Some(o)) => o,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            ui::error(&e);
            if json {
                println!("{}", json!({"ok": false, "errors": ui::messages("error")}));
            }
            return ExitCode::from(2);
        }
    };
    let start = std::time::Instant::now();
    let (mut units, mut jobs) = (vec![], vec![]);
    let _build = info_span!("build").entered();
    info!(files = o.files.len(), model = o.model, effort = o.effort, level = o.level, proofreader = if o.yolo { "nobody" } else { o.proofreader.as_deref().unwrap_or(&o.model) }, fallback = o.fallback, cache = o.cache, "started");
    let result = build(&o, &mut units, &mut jobs);
    if o.chat {
        jobs.iter().for_each(|j| ui::say(&ui::headings(&format!("===== {}: {} =====\n{}", j.file, j.task.name, j.chat.transcript()), ui::err)));
    }
    if let Err(e) = &result {
        ui::error(e);
    }
    let mut sum = llm::Usage::default();
    jobs.iter().for_each(|j| sum += j.chat.usage);
    info!(ok = result.is_ok(), calls = sum.calls, tokens_in = sum.tokens_in, tokens_out = sum.tokens_out, cost = sum.cost, seconds = llm::tenths(start.elapsed()), "finished");
    let mut slowest: Vec<&Job> = jobs.iter().filter(|j| j.chat.usage.calls > 0).collect();
    slowest.sort_by(|a, b| b.chat.usage.seconds.total_cmp(&a.chat.usage.seconds));
    for j in slowest.iter().take(5) {
        let u = j.chat.usage;
        debug!(name = j.task.name, seconds = u.seconds.round(), calls = u.calls, tokens_out = u.tokens_out, cost = u.cost, "among the slowest functions");
    }
    if o.json {
        println!("{:#}", report(&o, &units, &jobs, result.is_ok(), sum, start.elapsed().as_secs_f64()));
        return if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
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
        ui::say(&ui::err(ui::DIM, &format!("   {}", details.join(" · "))));
    }
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Everything about a build, for --json.
fn report(o: &Opts, units: &[Unit], jobs: &[Job], ok: bool, sum: llm::Usage, seconds: f64) -> Value {
    let outputs: Vec<String> = match (&o.output, o.stop) {
        _ if !ok => vec![],
        (Some(p), _) => vec![p.display().to_string()],
        (None, None) => vec!["a.out".into()],
        (None, Some('S')) => units.iter().map(|u| file_name(&u.file, "s").display().to_string()).collect(),
        (None, Some(_)) => o.files.iter().filter(|f| !f.ends_with(".o")).map(|f| file_name(f, "o").display().to_string()).collect(),
    };
    let function = |j: &Job| {
        let mut v = json!({"file": j.file, "name": j.task.name, "cached": j.cached});
        j.chat.usage.put(&mut v);
        if o.chat {
            v["chat"] = j.chat.messages.clone().into();
        }
        v
    };
    let mut v = json!({
        "ok": ok,
        "outputs": outputs,
        "errors": ui::messages("error"),
        "warnings": ui::messages("warning"),
        "model": o.model,
        "effort": o.effort,
        "optimisation": o.level,
        "tested": ok && o.test.is_some(),
        "seconds": (seconds * 10.0).round() / 10.0,
        "functions": jobs.iter().map(function).collect::<Vec<_>>(),
    });
    sum.put(&mut v);
    v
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

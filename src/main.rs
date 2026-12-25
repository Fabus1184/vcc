//! vcc, the vibe C compiler: our own preprocessor, assembler and linker, with a
//! language model where the compiler should be.
mod asm;
mod elf;
mod insn;
mod link;
mod llm;
mod pp;

use link::LinkError;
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
  -v            show the errors that are sent back to the model
  --chat        show the exact conversation with the model
  --model ID    OpenRouter model (or $VCC_MODEL)
  --effort E    how hard the model thinks: none, low (default), medium, high
  --save-asm F  also write the assembly here (one .c file)
  --costs       show what all model calls so far have cost
  -E --keep-system also prints the contents of system headers
  -O*, -g, -W*, -std=* are accepted and ignored";

const RETRIES: u64 = 3;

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
    keep_system: bool,
    save_asm: Option<PathBuf>,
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
            "--keep-system" => o.keep_system = true,
            "--save-asm" => o.save_asm = Some(value("")?.into()),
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
    Ok(Some(o))
}

/// One C file and the conversation that compiles it.
struct Unit {
    src: String,
    chat: llm::Chat,
    asm: String,
    verbose: bool,
}

impl Unit {
    /// Ask until the assembler accepts the answer.
    fn compile(&mut self) -> Res<elf::Obj> {
        loop {
            let reply = self.chat.ask().map_err(|e| format!("{}: {e}", self.src))?;
            self.asm = strip_fence(&reply);
            if self.asm.trim_start().starts_with("error:") {
                let lines: Vec<String> = self.asm.trim().lines().map(|l| format!("{}: {l}", self.src)).collect();
                return Err(lines.join("\n"));
            }
            let name = Path::new(&self.src).with_extension("s");
            match asm::assemble(&name.file_name().unwrap_or_default().to_string_lossy(), &self.asm) {
                Ok(o) => return Ok(o),
                Err(e) => self.complain("The assembler", &e)?,
            }
        }
    }

    /// Send errors back to the model, or give up when the retries are used up.
    fn complain(&mut self, tool: &str, errors: &str) -> Res<()> {
        let n = self.chat.usage.calls;
        if n > RETRIES {
            return Err(format!("{}: still broken after {n} attempts:\n{errors}", self.src));
        }
        if self.verbose {
            eprintln!("vcc: {}: {tool} is unhappy, retrying:\n{errors}", self.src);
        }
        self.chat.say("user", &format!("{tool} rejected this:\n{errors}\nAnswer with the complete corrected assembly file."));
        Ok(())
    }
}

/// Models like Markdown even when told not to.
fn strip_fence(s: &str) -> String {
    let body = s.find("```").and_then(|a| {
        let rest = &s[a + 3..];
        let rest = &rest[rest.find('\n')? + 1..];
        Some(&rest[..rest.find("```").unwrap_or(rest.len())])
    });
    format!("{}\n", body.unwrap_or(s).trim_end())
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

fn build(o: &Opts, units: &mut Vec<Unit>) -> Res<()> {
    let output = |f: &str, ext: &str| o.output.clone().unwrap_or_else(|| Path::new(Path::new(f).file_name().unwrap()).with_extension(ext));
    // Preprocess everything first: errors there cost nothing.
    for f in o.files.iter().filter(|f| f.ends_with(".c")) {
        let (code, warnings) = pp::preprocess(Path::new(f), &o.dirs, &o.defs, o.keep_system)?;
        warnings.iter().for_each(|w| eprintln!("{w}"));
        if o.stop == Some('E') {
            match &o.output {
                Some(p) => write(p, code.as_bytes())?,
                None => print!("{code}"),
            }
            continue;
        }
        let mut chat = llm::Chat {
            model: o.model.clone(),
            effort: o.effort.clone(),
            key: llm::api_key()?,
            file: f.clone(),
            show: o.chat,
            messages: vec![],
            usage: Default::default(),
        };
        chat.say("system", llm::SYSTEM);
        chat.say("user", &code);
        units.push(Unit { src: f.clone(), chat, asm: String::new(), verbose: o.verbose });
    }
    if o.stop == Some('E') {
        return Ok(());
    }

    let results: Vec<Res<elf::Obj>> = std::thread::scope(|s| {
        let threads: Vec<_> = units.iter_mut().map(|u| s.spawn(|| u.compile())).collect();
        threads.into_iter().map(|t| t.join().unwrap_or_else(|_| Err("internal error".into()))).collect()
    });
    if let (Some(p), [u]) = (&o.save_asm, &units[..]) {
        write(p, u.asm.as_bytes())?;
    }
    let errors: Vec<String> = results.iter().filter_map(|r| r.as_ref().err().cloned()).collect();
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    let mut compiled = results.into_iter().flatten();

    // Objects in command line order, each with the unit it came from.
    let (mut objs, mut from) = (vec![], vec![]);
    let mut next_unit = 0;
    for f in &o.files {
        let read = || std::fs::read(f).map_err(|e| format!("{f}: {e}"));
        if f.ends_with(".c") {
            objs.push(compiled.next().unwrap());
            from.push(Some(next_unit));
            next_unit += 1;
        } else if f.ends_with(".s") {
            objs.push(asm::assemble(f, &String::from_utf8_lossy(&read()?))?);
            from.push(None);
        } else {
            objs.push(elf::read_obj(f, &read()?).map_err(|e| format!("{f}: {e}"))?);
            from.push(None);
        }
    }
    match o.stop {
        Some('S') => units.iter().try_for_each(|u| write(&output(&u.src, "s"), u.asm.as_bytes())),
        Some(_) => o.files.iter().zip(&objs).filter(|(f, _)| !f.ends_with(".o")).try_for_each(|(f, obj)| write(&output(f, "o"), &elf::write_obj(obj))),
        None => {
            let exe = link_with_retries(o, units, objs, &from)?;
            write_exe(&o.output.clone().unwrap_or("a.out".into()), &exe)
        }
    }
}

fn link_with_retries(o: &Opts, units: &mut [Unit], mut objs: Vec<elf::Obj>, from: &[Option<usize>]) -> Res<Vec<u8>> {
    let mut libs = o.libs.iter().filter(|l| *l != "c").map(|l| link::load_lib(l)).collect::<Res<Vec<_>>>()?;
    libs.push(link::load_lib("c")?);
    loop {
        let (message, blamed): (String, Vec<usize>) = match link::link(&objs, &libs) {
            Ok(exe) => return Ok(exe),
            Err(LinkError::Other(e)) => return Err(e),
            Err(LinkError::Duplicate { name, first, second }) => {
                (format!("multiple definition of `{name}' in {} and {}", objs[first].name, objs[second].name), vec![first, second])
            }
            Err(LinkError::Undefined(list)) => {
                let show = |(obj, name): &(Option<usize>, String)| match obj {
                    Some(i) => format!("{}: undefined reference to `{name}'", objs[*i].name),
                    None => format!("undefined reference to `{name}'"),
                };
                let message = list.iter().map(show).collect::<Vec<_>>().join("\n");
                if let Ok(m) = link::load_lib("m") {
                    if !o.libs.iter().any(|l| l == "m") && list.iter().all(|(_, n)| m.has(n)) {
                        return Err(format!("{message}\n(these are in the math library: add -lm)"));
                    }
                }
                // Blame the file that uses the name, and any whose source mentions it.
                let mentions = |i: usize, n: &str| from[i].is_some_and(|u| units[u].chat.messages[1]["content"].as_str().is_some_and(|s| s.contains(n)));
                let blamed = (0..objs.len()).filter(|&i| list.iter().any(|(obj, n)| *obj == Some(i) || mentions(i, n))).collect();
                (message, blamed)
            }
        };
        let blamed: Vec<usize> = blamed.into_iter().filter(|&i| from[i].is_some()).collect();
        if blamed.is_empty() {
            return Err(message);
        }
        for i in blamed {
            let u = &mut units[from[i].unwrap()];
            u.complain(
                "The linker",
                &format!("{message}\nIf the C source itself is at fault, for example because it never defines a function it calls, answer with an `error:` line instead."),
            )?;
            objs[i] = u.compile()?;
        }
    }
}

fn main() -> ExitCode {
    let o = match parse_args() {
        Ok(Some(o)) => o,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("vcc: error: {e}");
            return ExitCode::from(2);
        }
    };
    let mut units = vec![];
    let result = build(&o, &mut units);
    if let Err(e) = &result {
        eprintln!("vcc: error: {e}");
    }
    let mut sum = llm::Usage::default();
    for u in units.iter().filter(|u| u.chat.usage.calls > 0) {
        let x = u.chat.usage;
        eprintln!("vcc: {}: {} model call{}, {} tokens in, {} out, {:.1}s, ${:.5}", u.src, x.calls, if x.calls == 1 { "" } else { "s" }, x.tokens_in, x.tokens_out, x.seconds, x.cost);
        sum += x;
    }
    if sum.calls > 0 {
        let t = llm::total();
        eprintln!("vcc: this build ${:.5}, all builds so far ${:.5} ({} calls)", sum.cost, t.cost, t.calls);
    }
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

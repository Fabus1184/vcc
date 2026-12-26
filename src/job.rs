//! One function on its way through the model: ask, check, retry, remember.
use crate::asm;
use crate::cc::{Region, Task};
use crate::elf::{Place, WRITE};
use crate::flow;
use crate::llm::{self, Chat};
use crate::raw;
use crate::ui;
use serde_json::{json, Value};
use std::path::PathBuf;
use tracing::{debug, error, info, info_span, warn};

type Res<T> = Result<T, String>;

const RETRIES: u32 = 3;
/// Model calls at the same time. They spend their time waiting, so this has nothing to do with CPUs.
const PARALLEL: usize = 256;

/// The C compiler may use these for struct copies and the like.
const HELPERS: [&str; 4] = ["memcpy", "memset", "memmove", "memcmp"];

pub struct Job {
    pub file: String,
    pub task: Task,
    pub chat: Chat,
    /// The accepted assembly, ready to go into the file's.
    pub asm: String,
    /// The model's words for it.
    reply: String,
    pub cached: bool,
    /// Why the model thinks the C source itself fails the test.
    pub blames_source: Option<String>,
    pub verbose: bool,
    /// The model that proofreads the code, if any.
    pub proofreader: Option<String>,
    /// Who gets the functions that the model refuses.
    pub fallback: Option<String>,
    /// Whether the model writes bytes instead of assembly.
    raw: bool,
    /// Whether all attempts were rejected.
    stuck: bool,
}

const PROOFREAD: &str = "Go through the C statement by statement and compare: is every statement there, are all loads and offsets right, is every register still valid where it is used, are widths, signs and conditions right? Harmless differences are fine. If the program behaves exactly as the C says, answer with the single word: correct\nOtherwise describe each mistake in one line, with the instruction that is wrong.";

impl Job {
    pub fn new(file: &str, task: Task, mut chat: Chat, verbose: bool, proofreader: Option<String>, fallback: Option<String>, raw: bool) -> Job {
        chat.say("system", &system(raw));
        chat.say("user", &task.prompt);
        Job { file: file.into(), task, chat, asm: String::new(), reply: String::new(), cached: false, blames_source: None, verbose, proofreader, fallback, raw, stuck: false }
    }

    fn fail<T>(&self, m: &str) -> Res<T> {
        Err(format!("{}: function `{}': {m}", self.file, self.task.name))
    }

    /// First compilation, from the cache if wanted and possible.
    pub fn start(&mut self, cache: bool) -> Res<()> {
        if cache {
            if let Some((reply, asm)) = self.recall().and_then(|r| self.check(&r).ok().map(|a| (r, a))) {
                self.chat.say("assistant", &reply);
                (self.reply, self.asm, self.cached) = (reply, asm, true);
                debug!("from the cache");
                return Ok(());
            }
        }
        let mut result = self.converse(false);
        if self.stuck {
            // Its own mistakes in the conversation may be what misleads it.
            warn!("starting over");
            if self.verbose {
                ui::say(&format!("{} {}: starting over with `{}'", ui::err(ui::YELLOW, "↻"), self.file, self.task.name));
            }
            self.chat.messages.truncate(2);
            self.chat.thoughts.clear();
            result = self.converse(false);
        }
        result
    }

    /// Ask until the assembler accepts the answer.
    fn converse(&mut self, may_keep: bool) -> Res<()> {
        // Useless answers in a row, and objections of the proofreader. They are counted apart, or
        // code that came late would go without proofreading.
        let (mut tries, mut objections, mut attempt) = (0, 0, 0);
        let mut doubted = false;
        loop {
            attempt += 1;
            let call = info_span!("write", attempt);
            let reply = match call.in_scope(|| self.chat.ask()) {
                Ok(r) => r,
                Err(e) if tries < RETRIES && [llm::OUT_OF_TOKENS, llm::NOTHING].contains(&e.as_str()) => {
                    if self.verbose {
                        ui::say(&format!("{} {}: asking again about `{}': {e}", ui::err(ui::YELLOW, "↻"), self.file, self.task.name));
                    }
                    warn!(why = e, "asking again");
                    tries += 1;
                    continue;
                }
                // Only once: if the fallback refuses too, that is final.
                Err(e) if e == llm::REFUSED && self.asm.is_empty() && self.fallback.is_some() => {
                    let other = self.chat.fresh(&self.fallback.take().unwrap())?;
                    if self.verbose {
                        ui::say(&format!("{} {}: asking {} about `{}': {e}", ui::err(ui::YELLOW, "↻"), self.file, other.model, self.task.name));
                    }
                    warn!(why = e, model = other.model, "asking the fallback model");
                    (self.chat.model, self.chat.key) = (other.model, other.key);
                    continue;
                }
                Err(e) if !self.asm.is_empty() && !may_keep => {
                    warn!(why = e, "keeping the code before the correction");
                    return Ok(());
                }
                Err(e) => return self.fail(&e),
            };
            let text = reply.trim();
            if may_keep && text.trim_matches(['`', '.', '\n']).eq_ignore_ascii_case("unchanged") {
                return Ok(());
            }
            if let Some(m) = text.strip_prefix("error:") {
                if may_keep {
                    // One function cannot judge the whole program; others may still be at fault.
                    self.blames_source = Some(m.trim().into());
                    return Ok(());
                }
                return self.fail(&format!("the model says:{m}"));
            }
            match self.check(&reply) {
                Ok(asm) => {
                    self.cached = false;
                    (self.reply, self.asm) = (reply, asm);
                    // Only once: it may well be right.
                    let text = tidy(&self.reply, &self.task, self.raw);
                    let (text, clear) = if self.raw { raw::meaning(&text) } else { (text, true) };
                    let doubts = if doubted || may_keep || !clear { vec![] } else { flow::doubts(&text, &self.task.facts) };
                    if !doubts.is_empty() {
                        info!(doubts = doubts.len(), first = doubts[0], "something is used before it has a value");
                        self.complain(&format!("Following your code line by line shows:\n{}\n\nCompare it with the C, from the first statement on. Answer with your complete corrected code, or with your code as it was if the C does the same.", doubts.join("\n")));
                        (doubted, tries) = (true, 0);
                        continue;
                    }
                    // After --test the test decides.
                    let mistakes = if self.proofreader.is_some() && !may_keep && objections < RETRIES { self.mistakes() } else { None };
                    let Some(m) = mistakes else { return Ok(()) };
                    info!(remarks = m.lines().count(), "the proofreader objects");
                    // Too difficult for this model: it does not get better from here on.
                    if objections == 1 && self.hand_over()? {
                        (tries, objections, doubted) = (0, 2, false);
                        continue;
                    }
                    self.complain(&format!("A proofreader compared your code with the C and says:\n{m}\n\nAnswer with your complete corrected code, or with your code as it was where the proofreader is wrong."));
                    (tries, objections) = (0, objections + 1);
                }
                Err(e) if tries == RETRIES && !may_keep && self.hand_over()? => {
                    info!(why = e, "no useful answer");
                    (tries, objections, doubted) = (0, objections.max(1), false);
                }
                // Better the code that was only suspected.
                Err(e) if tries == RETRIES && !self.asm.is_empty() && !may_keep => {
                    warn!(why = e, "keeping the code before the correction");
                    return Ok(());
                }
                Err(e) if tries == RETRIES => {
                    self.stuck = true;
                    return self.fail(&format!("still broken after {} attempts:\n{e}", tries + 1));
                }
                Err(e) => {
                    info!(errors = e.lines().count(), first = e.lines().next(), "the assembler objects");
                    self.complain(&format!("The assembler rejected this:\n{e}\n\nAnswer with your complete corrected code."));
                    tries += 1;
                }
            }
        }
    }

    /// Let the proofreader write the function from the beginning, if that is another model.
    fn hand_over(&mut self) -> Res<bool> {
        let Some(better) = self.proofreader.clone().filter(|p| *p != self.chat.model) else { return Ok(false) };
        let other = self.chat.fresh(&better)?;
        if self.verbose {
            ui::say(&format!("{} {}: {better} writes `{}' itself", ui::err(ui::YELLOW, "↻"), self.file, self.task.name));
        }
        warn!(model = better, "the proofreader writes it itself");
        (self.chat.model, self.chat.key) = (other.model, other.key);
        self.chat.messages.truncate(2);
        self.chat.thoughts.clear();
        Ok(true)
    }

    /// What a second look finds wrong, by a model that does not know who wrote it.
    fn mistakes(&mut self) -> Option<String> {
        let model = self.proofreader.as_ref()?;
        let mut chat = self.chat.fresh(model).ok()?;
        // Who is hired for finding mistakes gets some time for it: Sonnet found an overlooked
        // one 2 of 8 times with low effort and 8 of 8 with medium, for 12% more.
        if *model != self.chat.model && ["none", "low"].contains(&chat.effort.as_str()) {
            chat.effort = "medium".into();
        }
        chat.say("system", &system(self.raw));
        chat.say("user", &format!("{}\n\nProofread this translation of the function above:\n\n{}\n{}{PROOFREAD}", self.task.prompt, tidy(&self.reply, &self.task, self.raw), if self.raw { "Decode the bytes; the comments may be wrong. " } else { "" }));
        // Without an answer the code counts as good: the assembler took it.
        let answer = info_span!("proofread").in_scope(|| chat.ask());
        self.chat.usage += chat.usage;
        let answer = answer.inspect_err(|e| warn!(why = e, "not proofread")).ok()?;
        let last = answer.trim().lines().last().unwrap_or("").trim_matches(|c: char| !c.is_alphabetic()).to_lowercase();
        (last != "correct").then(|| answer.trim().to_string())
    }

    fn complain(&mut self, message: &str) {
        if self.verbose {
            let text: Vec<String> = message.lines().map(|l| ui::err(ui::DIM, &format!("  {l}"))).collect();
            ui::say(&format!("{} {}: asking again about `{}'\n{}", ui::err(ui::YELLOW, "↻"), self.file, self.task.name, text.join("\n")));
        }
        self.chat.say("user", message);
    }

    /// The finished program failed its test; have another look at this function.
    pub fn reconsider(&mut self, report: &str) -> Res<()> {
        self.blames_source = None;
        self.complain(&format!(
            "The whole program was built and its test failed:\n{report}\n\nThe fault may be in this function or in another one. Compare your assembly with the C source step by step. If it does exactly what the source says, answer with the single word: unchanged\nOtherwise answer with your complete corrected code. Never work around the test. If the C source itself is what fails the test, answer with a line starting with error: instead."
        ));
        self.converse(true)
    }

    /// Assemble the answer on its own and see that it stays within its bounds.
    fn check(&self, reply: &str) -> Res<String> {
        let name = &self.task.name;
        let drop = [".globl", ".global", ".type", ".size", ".file", ".ident", ".local"];
        let text = tidy(reply, &self.task, self.raw);
        let (text, meaning) = if self.raw { (raw::directives(&text)?, raw::meaning(&text).0) } else { (text.clone(), text) };
        let text: String = text.lines().filter(|l| !drop.iter().any(|d| l.trim_start().split_whitespace().next() == Some(d))).map(|l| format!("{l}\n")).collect();
        let mut errors = vec![];
        for (n, line) in meaning.lines().enumerate() {
            let code = line.split('#').next().unwrap();
            let words: Vec<&str> = code.split(|c: char| !(c.is_alphanumeric() || matches!(c, '%' | '_' | '.' | ':' | '$'))).filter(|w| !w.is_empty()).collect();
            let op = words.iter().find(|w| !w.ends_with(':')).copied().unwrap_or("");
            let moves_stack = words.last() == Some(&"%rsp") && code.trim_end().ends_with("%rsp") && !op.starts_with("cmp") && !op.starts_with("test");
            let frame = matches!(op, "ret" | "retq" | "leave" | "leaveq") || op.starts_with("push") || op.starts_with("pop") || moves_stack || words.contains(&&*format!("{name}:")) || words.contains(&".Lreturn:");
            if frame {
                errors.push(format!("line {}: `{}': entry, exit and stack frame are already written; output only the code in between and leave with jmp .Lreturn", n + 1, code.trim()));
            }
            if words.iter().any(|w| ["%rbx", "%ebx", "%bx", "%bl", "%r12", "%r13", "%r14", "%r15"].iter().any(|r| w.starts_with(r))) {
                errors.push(format!("line {}: `{}': callee-saved registers are not saved here, use the stack frame", n + 1, code.trim()));
            }
            if let Some(o) = operands(code).and_then(|(op, o)| o.into_iter().find(|o| !op.starts_with(['.', 'j']) && o.starts_with('-') && o.parse::<i64>().is_ok())) {
                errors.push(format!("line {}: `{}': {o} is an address without a register; variables are at {o}(%rbp)", n + 1, code.trim()));
            }
            if let Some(r) = trespass(code, &self.task.frame) {
                errors.push(format!("line {}: `{}': this access is not within the {} bytes of {} at {}(%rbp)", n + 1, code.trim(), r.size, r.name, r.at));
            }
        }
        if !text.trim_start().starts_with(".Lbody:") {
            errors.push("the code must start with the label .Lbody: followed by the first statement of the function".into());
        }
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        let text = format!("{name}:\n{}{text}    .text\n.Lreturn:\n{}", self.task.enter, self.task.leave);
        let obj = asm::assemble(&format!("{name}.s"), &format!("{text}{}", self.task.constants))?;
        for s in &obj.syms {
            let known = self.task.symbols.contains(&s.name);
            if s.place == Place::Undef && !known && !HELPERS.contains(&s.name.as_str()) {
                errors.push(format!("`{}' is not defined anywhere and the function does not use it", s.name));
            }
            if s.place == Place::Common {
                errors.push(format!("`{}': the function must not define variables; use stack slots", s.name));
            }
            if s.place != Place::Undef && known && s.name != *name {
                errors.push(format!("`{}' exists already, do not define it", s.name));
            }
        }
        if obj.secs.iter().any(|s| s.flags & WRITE != 0 && s.size > 0) {
            errors.push("the function must not define variables; use stack slots".into());
        }
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        let global = if self.task.global { format!("    .globl {name}\n") } else { String::new() };
        let body = asm::relabel(&format!("{text}    .text\n    .size {name}, .-{name}\n{}", self.task.constants), name);
        Ok(format!("\n    .text\n{global}    .type {name}, @function\n{body}"))
    }

    // ----- cache

    fn key(&self) -> Value {
        json!({"model": self.chat.model, "effort": self.chat.effort, "system": system(self.raw), "prompt": self.task.prompt, "proofread": self.proofreader})
    }

    fn path(&self) -> PathBuf {
        // FNV-1a; the file repeats the whole key, so a collision is only a miss.
        let hash = self.key().to_string().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        llm::home().join("cache").join(format!("{hash:016x}.json"))
    }

    fn recall(&self) -> Option<String> {
        let v: Value = serde_json::from_slice(&std::fs::read(self.path()).ok()?).ok()?;
        if v["key"] == self.key() { v["reply"].as_str().map(String::from) } else { None }
    }

    pub fn remember(&self) {
        let path = self.path();
        if self.asm.is_empty() || self.cached && path.exists() {
            return;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let r = std::fs::create_dir_all(path.parent().unwrap())
            .and_then(|_| std::fs::write(&tmp, json!({"key": self.key(), "reply": self.reply}).to_string()))
            .and_then(|_| std::fs::rename(&tmp, &path));
        if let Err(e) = r {
            ui::warn(&format!("could not write the cache: {e}"));
        }
    }

    pub fn forget(&self) {
        let _ = std::fs::remove_file(self.path());
    }
}

fn system(raw: bool) -> String {
    if raw { raw::system() } else { llm::SYSTEM.into() }
}

/// An instruction and its operands.
fn operands(code: &str) -> Option<(&str, Vec<String>)> {
    let code = code.rsplit_once(": ").map_or(code, |c| c.1).trim();
    let (op, rest) = code.split_once(char::is_whitespace)?;
    let (mut operands, mut depth) = (vec![String::new()], 0);
    for c in rest.chars().filter(|c| !c.is_whitespace()) {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 { operands.push(String::new()) } else { operands.last_mut().unwrap().push(c) }
    }
    Some((op, operands))
}

/// The variable that an instruction accesses only in part or beyond its end. Without a doubt
/// only: reading too much from an array or struct can be meant that way.
fn trespass<'a>(code: &str, frame: &'a [Region]) -> Option<&'a Region> {
    let (op, operands) = operands(code)?;
    let (i, at) = operands.iter().enumerate().find_map(|(i, o)| Some((i, o.strip_suffix("(%rbp)")?.parse::<i64>().ok()?)))?;
    let size = width(op, &operands)?;
    let reads = ["cmp", "test", "ucomi", "comi", "bt", "push", "div", "idiv", "fld", "fild", "call", "jmp"].iter().any(|r| op.starts_with(r)) || op.contains("mul") && operands.len() == 1;
    let writes = i + 1 == operands.len() && !reads;
    frame.iter().find(|r| at < r.at + r.size && at + size > r.at && (at < r.at || at + size > r.at + r.size) && (writes || r.scalar && at >= r.at))
}

/// How many bytes of memory an instruction accesses, if that is easy to say.
fn width(op: &str, operands: &[String]) -> Option<i64> {
    let suffix = |c: Option<char>| Some(match c? { 'b' => 1, 'w' => 2, 'l' => 4, 'q' => 8, _ => return None });
    if op.starts_with("lea") || op.starts_with("rep") || op.starts_with("lock") {
        return None;
    }
    if op.starts_with("set") {
        return Some(1);
    }
    if op.starts_with("cvt") {
        return match op {
            "cvtss2sd" | "cvtsi2sdl" | "cvtsi2ssl" => Some(4),
            "cvtsd2ss" | "cvtsi2sdq" | "cvtsi2ssq" => Some(8),
            _ => None,
        };
    }
    if op.starts_with('f') {
        return match op {
            "flds" | "fsts" | "fstps" | "fildl" | "fistl" | "fistpl" | "fisttpl" => Some(4),
            "fldl" | "fstl" | "fstpl" | "fildq" | "fildll" | "fistpq" | "fistpll" | "fisttpq" | "fisttpll" => Some(8),
            "fldt" | "fstpt" => Some(10),
            _ => None,
        };
    }
    if op.starts_with("movz") || op.starts_with("movs") && !["movss", "movsd"].contains(&op) {
        return suffix(op.chars().nth(4));
    }
    if operands.iter().any(|o| o.starts_with("%xmm")) {
        return match op {
            "movd" => Some(4),
            "movq" => Some(8),
            "movss" | "addss" | "subss" | "mulss" | "divss" | "ucomiss" | "comiss" | "sqrtss" => Some(4),
            "movsd" | "addsd" | "subsd" | "mulsd" | "divsd" | "ucomisd" | "comisd" | "sqrtsd" => Some(8),
            _ => None,
        };
    }
    // The count of a shift says nothing.
    let register = operands.iter().rev().find_map(|o| asm::register(o.strip_prefix('%')?)).filter(|_| operands.last().is_some_and(|o| o.starts_with('%')) || op.starts_with("mov"));
    register.and_then(|r| if let asm::Class::Gp(n) = r.class { Some(n as i64) } else { None }).or(suffix(op.chars().last()))
}

/// Slips with a single right answer: a missing first label, words before it, and a variable
/// of the stack frame written like a global one.
fn tidy(reply: &str, task: &Task, raw: bool) -> String {
    let text = strip_fence(reply);
    if raw {
        // Words before the code.
        return match text.lines().position(|l| l.trim_start().starts_with(".Lbody:")) {
            Some(n) => text.lines().skip(n).map(|l| format!("{l}\n")).collect(),
            None => text,
        };
    }
    let before = |n: usize| text.lines().take(n).map(|l| format!("{l}\n")).collect::<String>();
    let mut text = match text.lines().position(|l| l.trim_start().starts_with(".Lbody:")) {
        // What the assembler understands is not chatter.
        Some(n) if asm::assemble("chatter", &before(n)).is_err() => text.lines().skip(n).map(|l| format!("{l}\n")).collect(),
        _ if text.contains(".Lbody") => text,
        _ => format!(".Lbody:\n{text}"),
    };
    for r in task.frame.iter().filter(|r| r.scalar && !task.symbols.contains(&r.name)) {
        let global = format!("{}(%rip)", r.name);
        let mut from = 0;
        while let Some(i) = text[from..].find(&global).map(|i| from + i) {
            let whole = !text[..i].ends_with(|c: char| c.is_alphanumeric() || "_.$".contains(c));
            let place = if whole { format!("{}(%rbp)", r.at) } else { global.clone() };
            text.replace_range(i..i + global.len(), &place);
            from = i + place.len();
        }
    }
    // A section for constants without any.
    while let Some((rest, last)) = text.trim_end().rsplit_once('\n') {
        if ![".section", ".text", ".align", ".data"].iter().any(|d| last.trim().split(' ').next() == Some(d)) {
            break;
        }
        text = format!("{rest}\n");
    }
    text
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

/// Run something on every job, a few at a time. All errors are collected.
pub fn each(what: &str, jobs: &mut [Job], f: impl Fn(&mut Job) -> Res<()> + Sync) -> Res<()> {
    let queue = std::sync::Mutex::new(jobs.iter_mut());
    let errors = std::sync::Mutex::new(vec![]);
    let total = queue.lock().unwrap().len();
    let parent = tracing::Span::current();
    info!(functions = total, "{what}");
    ui::Progress::during(what, total, |progress| std::thread::scope(|s| {
        for _ in 0..total.min(PARALLEL) {
            s.spawn(|| loop {
                let Some(job) = queue.lock().unwrap().next() else { return };
                let name = job.task.name.clone();
                progress.begin(&name);
                let result = info_span!(parent: &parent, "function", name).in_scope(|| {
                    let (before, start) = (job.chat.usage, std::time::Instant::now());
                    debug!(file = job.file, prompt = job.task.prompt.len(), "started");
                    let result = f(job);
                    let u = job.chat.usage;
                    match &result {
                        Ok(()) => info!(calls = u.calls - before.calls, cost = u.cost - before.cost, seconds = llm::tenths(start.elapsed()), "done"),
                        Err(e) => error!("{e}"),
                    }
                    result
                });
                progress.end(&name);
                if let Err(e) = result {
                    errors.lock().unwrap().push(e);
                }
            });
        }
    }));
    let errors = errors.into_inner().unwrap();
    if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) }
}

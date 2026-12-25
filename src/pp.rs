//! The preprocessor: C source in, one flat list of tokens out.
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;

type Res<T> = Result<T, String>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Ident,
    Num,
    Str,
    Char,
    Punct,
    Newline,
}

/// A finished token, with where it came from.
#[derive(Clone, Debug)]
pub struct CTok {
    pub kind: Kind,
    pub text: Rc<str>,
    /// Needs a space before it.
    pub space: bool,
    pub line: u32,
    pub col: u32,
    pub file: Rc<str>,
    pub system: bool,
}

#[derive(Clone, Debug)]
struct Tok {
    kind: Kind,
    text: Rc<str>,
    /// Whitespace before the token.
    ws: bool,
    line: u32,
    col: u32,
    /// Macros this token came out of, which must not expand again.
    hide: Rc<Vec<Rc<str>>>,
}

impl Tok {
    fn new(kind: Kind, text: &str, ws: bool, line: u32) -> Tok {
        Tok { kind, text: text.into(), ws, line, col: 0, hide: Rc::default() }
    }
    fn is(&self, s: &str) -> bool {
        &*self.text == s && matches!(self.kind, Kind::Punct | Kind::Ident)
    }
}

const PUNCTS: [&str; 24] = [
    "...", "<<=", ">>=", "##", "->", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "::",
];

fn lex(src: &str, first_line: u32) -> Vec<Tok> {
    // Splice lines first, remembering how many physical lines each newline stands for.
    let src = src.replace("\r\n", "\n");
    let mut c: Vec<char> = Vec::with_capacity(src.len());
    let mut lines: Vec<u32> = Vec::with_capacity(src.len());
    let (mut it, mut line) = (src.chars().peekable(), first_line);
    while let Some(ch) = it.next() {
        if ch == '\\' && it.peek() == Some(&'\n') {
            it.next();
            line += 1;
            continue;
        }
        c.push(ch);
        lines.push(line);
        if ch == '\n' {
            line += 1;
        }
    }
    let (mut out, mut i, mut ws) = (vec![], 0, false);
    let mut line_start = 0;
    let at = |i: usize| c.get(i).copied().unwrap_or('\0');
    let word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '$';
    while i < c.len() {
        let (ch, start, line) = (c[i], i, lines[i]);
        if ch == '\n' {
            out.push(Tok::new(Kind::Newline, "\n", ws, line));
            ws = false;
            i += 1;
            line_start = i;
            continue;
        }
        if ch.is_whitespace() {
            ws = true;
            i += 1;
            continue;
        }
        if ch == '/' && at(i + 1) == '/' {
            while i < c.len() && c[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && at(i + 1) == '*' {
            i += 2;
            while i < c.len() && !(c[i] == '*' && at(i + 1) == '/') {
                i += 1;
            }
            i += 2;
            ws = true;
            continue;
        }
        let quote = if ch == '"' || ch == '\'' {
            Some(i)
        } else {
            // Encoding prefixes: L"", u8"", u"", U"".
            let n = if ch == 'u' && at(i + 1) == '8' { 2 } else { 1 };
            ("LuU".contains(ch) && matches!(at(i + n), '"' | '\'')).then_some(i + n)
        };
        let closed = quote.and_then(|q| {
            let mut j = q + 1;
            while j < c.len() && c[j] != c[q] && c[j] != '\n' {
                j += if c[j] == '\\' { 2 } else { 1 };
            }
            (at(j) == c[q]).then_some((j + 1, c[q]))
        });
        let kind = if let Some((end, q)) = closed {
            i = end;
            if q == '"' { Kind::Str } else { Kind::Char }
        } else if ch.is_ascii_digit() || ch == '.' && at(i + 1).is_ascii_digit() {
            while word(at(i)) || at(i) == '.' || at(i) == '\'' && word(at(i + 1)) || "+-".contains(at(i)) && "eEpP".contains(at(i - 1)) {
                i += 1;
            }
            Kind::Num
        } else if word(ch) {
            while word(at(i)) {
                i += 1;
            }
            Kind::Ident
        } else {
            let p = PUNCTS.iter().find(|p| p.chars().enumerate().all(|(k, x)| at(i + k) == x));
            i += p.map_or(1, |p| p.len());
            Kind::Punct
        };
        // Tabs count as four columns.
        let col = c[line_start.min(start)..start].iter().map(|&c| if c == '\t' { 4 } else { 1 }).sum();
        out.push(Tok { col, ..Tok::new(kind, &c[start..i].iter().collect::<String>(), ws, line) });
        ws = false;
    }
    if out.last().is_some_and(|t| t.kind != Kind::Newline) {
        out.push(Tok::new(Kind::Newline, "\n", false, line));
    }
    out
}

struct Macro {
    /// None for object-like macros.
    params: Option<Vec<Rc<str>>>,
    variadic: bool,
    body: Vec<Tok>,
}

struct File {
    path: PathBuf,
    system: bool,
    name: Rc<str>,
    /// Where in the search path it was found, for #include_next.
    dir: Option<usize>,
    toks: Vec<Tok>,
    pos: usize,
}

/// One `#if`: is this branch live, was any branch taken, was the parent live.
struct Cond {
    live: bool,
    taken: bool,
    parent: bool,
    line: u32,
}

pub struct Pp {
    macros: HashMap<Rc<str>, Rc<Macro>>,
    dirs: Vec<(PathBuf, bool)>,
    once: HashSet<PathBuf>,
    guards: HashMap<PathBuf, Rc<str>>,
    file: File,
    depth: usize,
    counter: u32,
    out: String,
    toks: Vec<CTok>,
    /// Any warnings, for the driver to print.
    pub warnings: Vec<String>,
}

const OWN: [(&str, &str); 8] = [
    ("stddef.h", include_str!("../include/stddef.h")),
    ("stdarg.h", include_str!("../include/stdarg.h")),
    ("stdbool.h", include_str!("../include/stdbool.h")),
    ("stdalign.h", include_str!("../include/stdalign.h")),
    ("stdnoreturn.h", include_str!("../include/stdnoreturn.h")),
    ("iso646.h", include_str!("../include/iso646.h")),
    ("limits.h", include_str!("../include/limits.h")),
    ("float.h", include_str!("../include/float.h")),
];
const OWN_DIR: &str = "<vcc>";

const PREDEFINED: &str = "
#define __VCC__ 1
#define __VERSION__ \"vcc, a vibe compiler\"
#define __STDC__ 1
#define __STDC_VERSION__ 201710L
#define __STDC_HOSTED__ 1
#define __STDC_NO_ATOMICS__ 1
#define __STDC_NO_COMPLEX__ 1
#define __STDC_NO_THREADS__ 1
#define __STDC_NO_VLA__ 1
#define __x86_64__ 1
#define __x86_64 1
#define __amd64__ 1
#define __amd64 1
#define __LP64__ 1
#define _LP64 1
#define __ELF__ 1
#define __linux__ 1
#define __linux 1
#define linux 1
#define __gnu_linux__ 1
#define __unix__ 1
#define __unix 1
#define unix 1
#define __CHAR_BIT__ 8
#define __SIZEOF_SHORT__ 2
#define __SIZEOF_INT__ 4
#define __SIZEOF_LONG__ 8
#define __SIZEOF_LONG_LONG__ 8
#define __SIZEOF_POINTER__ 8
#define __SIZEOF_FLOAT__ 4
#define __SIZEOF_DOUBLE__ 8
#define __SIZEOF_SIZE_T__ 8
#define __SIZEOF_WCHAR_T__ 4
#define __ORDER_LITTLE_ENDIAN__ 1234
#define __ORDER_BIG_ENDIAN__ 4321
#define __BYTE_ORDER__ __ORDER_LITTLE_ENDIAN__
#define __SIZE_TYPE__ unsigned long
#define __PTRDIFF_TYPE__ long
#define __WCHAR_TYPE__ int
#define __INTPTR_TYPE__ long
#define __UINTPTR_TYPE__ unsigned long
#define __INT_MAX__ 2147483647
#define __LONG_MAX__ 9223372036854775807L
#define __extension__
";

pub struct Output {
    pub tokens: Vec<CTok>,
    /// The same as text, for -E.
    pub text: String,
    pub warnings: Vec<String>,
}

/// Preprocess a C file. `defs` holds -D and -U options in order, as "Dname=value" or "Uname".
pub fn preprocess(path: &Path, dirs: &[PathBuf], defs: &[String]) -> Res<Output> {
    let text = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut search: Vec<(PathBuf, bool)> = dirs.iter().map(|d| (d.clone(), false)).collect();
    search.extend([OWN_DIR, "/usr/local/include", "/usr/include/x86_64-linux-gnu", "/usr/include"].map(|d| (PathBuf::from(d), true)));
    let file = |path: &Path, text: &str| File { path: path.into(), system: false, name: path.display().to_string().into(), dir: None, toks: lex(text, 1), pos: 0 };
    let mut pp = Pp {
        macros: HashMap::new(),
        dirs: search,
        once: HashSet::new(),
        guards: HashMap::new(),
        file: file(Path::new("<command line>"), PREDEFINED),
        depth: 0,
        counter: 0,
        out: String::new(),
        toks: vec![],
        warnings: vec![],
    };
    pp.run()?;
    let mut cmdline = String::new();
    for d in defs {
        let (name, value) = d[1..].split_once('=').unwrap_or((&d[1..], "1"));
        cmdline += &if d.starts_with('D') { format!("#define {name} {value}\n") } else { format!("#undef {name}\n") };
    }
    pp.file = file(Path::new("<command line>"), &cmdline);
    pp.run()?;
    pp.out.clear();
    pp.file = file(path, &String::from_utf8_lossy(&text));
    pp.run()?;
    Ok(Output { tokens: pp.toks, text: pp.out, warnings: pp.warnings })
}

impl Pp {
    fn err<T>(&self, line: u32, msg: impl AsRef<str>) -> Res<T> {
        Err(format!("{}:{line}: error: {}", self.file.path.display(), msg.as_ref()))
    }

    /// Next line of the current file without its newline.
    fn next_line(&mut self) -> Option<Vec<Tok>> {
        let rest = &self.file.toks[self.file.pos..];
        let n = rest.iter().position(|t| t.kind == Kind::Newline)?;
        let line = rest[..n].to_vec();
        self.file.pos += n + 1;
        Some(line)
    }

    fn run(&mut self) -> Res<()> {
        let mut conds: Vec<Cond> = vec![];
        self.find_guard();
        while let Some(line) = self.next_line() {
            let live = conds.last().is_none_or(|c| c.live);
            if line.first().is_some_and(|t| t.is("#")) {
                self.directive(&line, &mut conds, live)?;
            } else if live && !line.is_empty() {
                let toks = self.expand(line.into(), true, false)?;
                self.print(&toks);
            }
        }
        match conds.last() {
            Some(c) => self.err(c.line, "unterminated #if"),
            None => Ok(()),
        }
    }

    /// Remember `#ifndef X / #define X ... #endif` files so they are read once.
    fn find_guard(&mut self) {
        let t: Vec<&Tok> = self.file.toks.iter().filter(|t| t.kind != Kind::Newline).take(6).collect();
        if let [a, b, name, c, d, same] = t[..] {
            if a.is("#") && b.is("ifndef") && c.is("#") && d.is("define") && name.text == same.text {
                let (mut depth, mut end) = (0, None);
                let toks = &self.file.toks;
                for i in 0..toks.len() - 1 {
                    if toks[i].is("#") && (i == 0 || toks[i - 1].kind == Kind::Newline) {
                        if toks[i + 1].text.starts_with("if") {
                            depth += 1;
                        } else if toks[i + 1].is("endif") {
                            depth -= 1;
                            if depth == 0 {
                                end.get_or_insert(i + 2);
                            }
                        } else if depth == 1 && toks[i + 1].text.starts_with("el") {
                            return;
                        }
                    }
                }
                if end.is_some_and(|e| toks[e..].iter().all(|t| t.kind == Kind::Newline)) {
                    self.guards.insert(self.file.path.clone(), name.text.clone());
                }
            }
        }
    }

    fn print(&mut self, toks: &[Tok]) {
        let mut prev: Option<&Tok> = None;
        for t in toks {
            let mut space = false;
            if let Some(p) = prev {
                let glued = || {
                    let l = lex(&format!("{}{}", p.text, t.text), 1);
                    l.len() != 3 || l[0].text != p.text
                };
                space = t.ws || glued();
                if space {
                    self.out.push(' ');
                }
            }
            self.toks.push(CTok { kind: t.kind, text: t.text.clone(), space, line: t.line, col: t.col, file: self.file.name.clone(), system: self.file.system });
            self.out.push_str(&t.text);
            prev = Some(t);
        }
        if prev.is_some() {
            self.out.push('\n');
        }
    }

    fn directive(&mut self, line: &[Tok], conds: &mut Vec<Cond>, live: bool) -> Res<()> {
        let Some(name) = line.get(1) else { return Ok(()) };
        let (at, args) = (name.line, &line[2..]);
        let test = |pp: &Pp| match args.first() {
            Some(t) if t.kind == Kind::Ident => Ok(pp.macros.contains_key(&t.text) || is_builtin(&t.text)),
            _ => pp.err(at, "macro name missing"),
        };
        match &*name.text {
            "if" | "ifdef" | "ifndef" => {
                let yes = live
                    && match &*name.text {
                        "if" => self.condition(args, at)?,
                        "ifdef" => test(self)?,
                        _ => !test(self)?,
                    };
                conds.push(Cond { live: yes, taken: yes, parent: live, line: at });
            }
            "elif" | "else" | "elifdef" | "elifndef" => {
                let Some(c) = conds.last() else { return self.err(at, format!("#{} without #if", name.text)) };
                let yes = c.parent
                    && !c.taken
                    && match &*name.text {
                        "elif" => self.condition(args, at)?,
                        "elifdef" => test(self)?,
                        "elifndef" => !test(self)?,
                        _ => true,
                    };
                let c = conds.last_mut().unwrap();
                c.live = yes;
                c.taken |= yes;
            }
            "endif" => {
                if conds.pop().is_none() {
                    return self.err(at, "#endif without #if");
                }
            }
            _ if !live => {}
            "define" => self.define(args, at)?,
            "undef" => match args.first() {
                Some(t) => drop(self.macros.remove(&t.text)),
                None => return self.err(at, "macro name missing"),
            },
            "include" | "include_next" => self.include(args, at, &*name.text == "include_next")?,
            "error" => return self.err(at, format!("#error {}", join(args))),
            "warning" => {
                if !self.file.system {
                    self.warnings.push(format!("{}:{at}: warning: {}", self.file.path.display(), join(args)));
                }
            }
            "pragma" => {
                if args.first().is_some_and(|t| t.is("once")) {
                    self.once.insert(self.file.path.clone());
                }
            }
            "line" | "ident" => {}
            _ if name.kind == Kind::Num => {}
            other => return self.err(at, format!("unknown directive #{other}")),
        }
        Ok(())
    }

    fn define(&mut self, args: &[Tok], at: u32) -> Res<()> {
        let Some(name) = args.first().filter(|t| t.kind == Kind::Ident) else { return self.err(at, "macro name missing") };
        // glibc removes attributes for compilers other than gcc; the parser wants to see them.
        if self.file.system && name.is("__attribute__") {
            return Ok(());
        }
        let mut m = Macro { params: None, variadic: false, body: vec![] };
        let mut rest = &args[1..];
        if rest.first().is_some_and(|t| t.is("(") && !t.ws) {
            let Some(end) = rest.iter().position(|t| t.is(")")) else { return self.err(at, "missing `)' in macro parameters") };
            let mut params: Vec<Rc<str>> = vec![];
            for t in rest[1..end].iter().filter(|t| !t.is(",")) {
                if t.is("...") {
                    // `...` or the GNU form `args...`
                    if rest[1..end].iter().rev().nth(1).is_none_or(|p| p.is(",")) {
                        params.push("__VA_ARGS__".into());
                    }
                    m.variadic = true;
                } else if t.kind == Kind::Ident {
                    params.push(t.text.clone());
                } else {
                    return self.err(at, format!("unexpected `{}' in macro parameters", t.text));
                }
            }
            m.params = Some(params);
            rest = &rest[end + 1..];
        }
        m.body = rest.to_vec();
        if let Some(t) = m.body.first_mut() {
            t.ws = false;
        }
        self.macros.insert(name.text.clone(), Rc::new(m));
        Ok(())
    }

    fn include(&mut self, args: &[Tok], at: u32, next: bool) -> Res<()> {
        let mut toks = args.to_vec();
        if toks.first().is_some_and(|t| t.kind == Kind::Ident) {
            toks = self.expand(toks.into(), false, false)?;
        }
        let (name, quoted) = match toks.first() {
            Some(t) if t.kind == Kind::Str => (t.text.trim_matches('"').to_string(), true),
            Some(t) if t.is("<") => {
                let end = toks.iter().position(|t| t.is(">")).unwrap_or(toks.len());
                (toks[1..end].iter().map(|t| &*t.text).collect(), false)
            }
            _ => return self.err(at, "expected \"file\" or <file> after #include"),
        };
        let Some((path, dir, system, text)) = self.find(&name, quoted, next) else {
            return self.err(at, format!("{name}: no such file"));
        };
        if self.once.contains(&path) || self.guards.get(&path).is_some_and(|g| self.macros.contains_key(g)) {
            return Ok(());
        }
        if self.depth > 100 {
            return self.err(at, "#include nested too deeply");
        }
        let file = File { name: path.display().to_string().into(), path, system, dir, toks: lex(&text, 1), pos: 0 };
        let outer = std::mem::replace(&mut self.file, file);
        self.depth += 1;
        let r = self.run();
        self.depth -= 1;
        self.file = outer;
        r
    }

    fn find(&self, name: &str, quoted: bool, next: bool) -> Option<(PathBuf, Option<usize>, bool, String)> {
        let read = |p: &Path| {
            if let Ok(own) = p.strip_prefix(OWN_DIR) {
                return OWN.iter().find(|o| Path::new(o.0) == own).map(|o| o.1.to_string());
            }
            if p.is_file() { std::fs::read(p).ok().map(|b| String::from_utf8_lossy(&b).into_owned()) } else { None }
        };
        if quoted && !next {
            let p = self.file.path.parent().unwrap_or(Path::new("")).join(name);
            if let Some(t) = read(&p) {
                return Some((p, self.file.dir, self.file.system, t));
            }
        }
        let from = if next { self.file.dir.map_or(0, |d| d + 1) } else { 0 };
        (from..self.dirs.len()).find_map(|i| {
            let (d, system) = &self.dirs[i];
            let p = d.join(name);
            read(&p).map(|t| (p, Some(i), *system, t))
        })
    }

    /// Expand macros. With `more`, a call may continue on the following lines of the file.
    /// With `cond`, the operands of `defined` and friends are resolved for #if.
    fn expand(&mut self, mut input: VecDeque<Tok>, more: bool, cond: bool) -> Res<Vec<Tok>> {
        let mut out: Vec<Tok> = vec![];
        while let Some(t) = input.pop_front() {
            if t.kind != Kind::Ident || t.hide.contains(&t.text) {
                out.push(t);
                continue;
            }
            if cond && (&*t.text == "defined" || t.text.starts_with("__has_")) {
                let v = self.query(&t, &mut input)?;
                out.push(Tok::new(Kind::Num, if v { "1" } else { "0" }, true, t.line));
                continue;
            }
            let builtin = match &*t.text {
                "__LINE__" => Some((Kind::Num, t.line.to_string())),
                "__FILE__" => Some((Kind::Str, format!("{:?}", self.file.path.display().to_string()))),
                "__COUNTER__" => {
                    self.counter += 1;
                    Some((Kind::Num, (self.counter - 1).to_string()))
                }
                // Fixed, so that builds are repeatable.
                "__DATE__" => Some((Kind::Str, "\"Jan  1 1970\"".into())),
                "__TIME__" => Some((Kind::Str, "\"00:00:00\"".into())),
                _ => None,
            };
            if let Some((k, s)) = builtin {
                out.push(Tok { col: t.col, ..Tok::new(k, &s, t.ws, t.line) });
                continue;
            }
            let Some(m) = self.macros.get(&t.text).cloned() else {
                out.push(t);
                continue;
            };
            let mut hide: Vec<Rc<str>> = (*t.hide).clone();
            let args = match &m.params {
                None => vec![],
                Some(params) => {
                    while more && input.is_empty() {
                        // Only look further if the next line does start with a parenthesis.
                        let ahead = self.file.toks[self.file.pos..].iter().find(|t| t.kind != Kind::Newline);
                        if !ahead.is_some_and(|t| t.is("(")) {
                            break;
                        }
                        input.extend(self.next_line().unwrap_or_default());
                    }
                    if !input.front().is_some_and(|t| t.is("(")) {
                        out.push(t);
                        continue;
                    }
                    let (args, close) = self.arguments(&t, &mut input, more, params.len(), m.variadic)?;
                    hide.retain(|h| close.hide.contains(h));
                    args
                }
            };
            hide.push(t.text.clone());
            let hide = Rc::new(hide);
            let mut body = self.substitute(&m, &args, &t)?;
            if let Some(first) = body.first_mut() {
                first.ws = t.ws;
            }
            for mut b in body.into_iter().rev() {
                b.line = t.line;
                b.col = t.col;
                if b.hide.is_empty() {
                    b.hide = hide.clone();
                } else {
                    let mut h = (*b.hide).clone();
                    h.extend(hide.iter().filter(|x| !b.hide.contains(x)).cloned());
                    b.hide = Rc::new(h);
                }
                input.push_front(b);
            }
        }
        Ok(out)
    }

    fn arguments(&mut self, name: &Tok, input: &mut VecDeque<Tok>, more: bool, want: usize, variadic: bool) -> Res<(Vec<Vec<Tok>>, Tok)> {
        input.pop_front();
        let (mut args, mut cur, mut depth) = (vec![], vec![], 0);
        let mut newline = false;
        loop {
            let Some(mut t) = input.pop_front() else {
                match if more { self.next_line() } else { None } {
                    Some(l) if l.first().is_some_and(|t| t.is("#")) => return self.err(name.line, format!("directive inside the arguments of `{}'", name.text)),
                    Some(l) => input.extend(l),
                    None => return self.err(name.line, format!("unterminated call of macro `{}'", name.text)),
                }
                newline = true;
                continue;
            };
            t.ws |= std::mem::take(&mut newline);
            if t.is("(") {
                depth += 1;
            } else if t.is(")") {
                if depth == 0 {
                    args.push(cur);
                    if want == 0 && args.len() == 1 && args[0].is_empty() {
                        args.clear();
                    }
                    if variadic && args.len() + 1 == want {
                        args.push(vec![]);
                    }
                    if args.len() != want {
                        return self.err(name.line, format!("macro `{}' wants {want} argument(s), got {}", name.text, args.len()));
                    }
                    return Ok((args, t));
                }
                depth -= 1;
            } else if t.is(",") && depth == 0 && !(variadic && args.len() + 1 == want) {
                args.push(std::mem::take(&mut cur));
                continue;
            }
            cur.push(t);
        }
    }

    fn substitute(&mut self, m: &Macro, args: &[Vec<Tok>], call: &Tok) -> Res<Vec<Tok>> {
        let none = vec![];
        let params = m.params.as_ref().unwrap_or(&none);
        let param = |t: &Tok| if t.kind == Kind::Ident { params.iter().position(|p| *p == t.text) } else { None };
        let last_empty = m.variadic && args.last().is_some_and(|a| a.is_empty());
        let mut out: Vec<Tok> = vec![];
        let (body, mut i) = (&m.body, 0);
        // Set when the left operand of ## was an empty argument.
        let mut empty_left = false;
        while i < body.len() {
            let t = &body[i];
            if t.is("##") && i > 0 && i + 1 < body.len() {
                i += 1;
                let r = &body[i];
                i += 1;
                let mut right = match param(r) {
                    Some(p) => {
                        // GNU `, ## __VA_ARGS__`: drop the comma if there are no arguments.
                        if m.variadic && p + 1 == params.len() && out.last().is_some_and(|t| t.is(",")) {
                            if last_empty {
                                out.pop();
                            } else {
                                out.extend(self.expand(args[p].clone().into(), false, false)?);
                            }
                            continue;
                        }
                        args[p].clone()
                    }
                    None => vec![r.clone()],
                };
                if right.is_empty() {
                    continue;
                }
                if !std::mem::take(&mut empty_left) {
                    if let Some(l) = out.pop() {
                        let r = right.remove(0);
                        let text = format!("{}{}", l.text, r.text);
                        let joined = lex(&text, call.line);
                        if joined.len() != 2 {
                            return self.err(call.line, format!("pasting `{}' and `{}' does not give a valid token", l.text, r.text));
                        }
                        out.push(Tok { ws: l.ws, ..joined[0].clone() });
                    }
                }
                out.extend(right);
                continue;
            }
            i += 1;
            if t.is("#") && m.params.is_some() {
                let Some(p) = body.get(i).and_then(&param) else { return self.err(call.line, "`#' is not followed by a macro parameter") };
                i += 1;
                let text = join(&args[p]);
                let mut s = String::from("\"");
                let mut quoted = None;
                for ch in text.chars() {
                    // Escape quotes everywhere, backslashes only inside literals.
                    if ch == '"' || ch == '\\' && quoted.is_some() {
                        s.push('\\');
                    }
                    s.push(ch);
                    match quoted {
                        Some((q, false)) if ch == q => quoted = None,
                        Some((q, esc)) => quoted = Some((q, ch == '\\' && !esc)),
                        None if ch == '"' || ch == '\'' => quoted = Some((ch, false)),
                        None => {}
                    }
                }
                s.push('"');
                out.push(Tok::new(Kind::Str, &s, t.ws, call.line));
                continue;
            }
            if t.is("__VA_OPT__") && m.variadic && body.get(i).is_some_and(|t| t.is("(")) {
                let mut depth = 0;
                let start = i + 1;
                while i < body.len() {
                    depth += body[i].is("(") as i32 - body[i].is(")") as i32;
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
                if !last_empty {
                    let inner = Macro { params: m.params.clone(), variadic: true, body: body[start..i - 1].to_vec() };
                    out.extend(self.substitute(&inner, args, call)?);
                }
                continue;
            }
            match param(t) {
                Some(p) => {
                    let pasted = body.get(i).is_some_and(|t| t.is("##"));
                    let mut a = if pasted { args[p].clone() } else { self.expand(args[p].clone().into(), false, false)? };
                    empty_left = pasted && a.is_empty();
                    if let Some(f) = a.first_mut() {
                        f.ws = t.ws;
                    }
                    out.extend(a);
                }
                None => out.push(t.clone()),
            }
        }
        Ok(out)
    }

    /// `defined X`, `__has_include(...)` and the other `__has_*` tests.
    fn query(&mut self, name: &Tok, input: &mut VecDeque<Tok>) -> Res<bool> {
        let paren = input.front().is_some_and(|t| t.is("("));
        let mut arg = vec![];
        if paren {
            input.pop_front();
            let mut depth = 1;
            while let Some(t) = input.pop_front() {
                depth += t.is("(") as i32 - t.is(")") as i32;
                if depth == 0 {
                    break;
                }
                arg.push(t);
            }
        } else if &*name.text == "defined" {
            arg.extend(input.pop_front());
        }
        let Some(first) = arg.first() else { return self.err(name.line, format!("`{}' needs an operand", name.text)) };
        Ok(match &*name.text {
            "defined" => self.macros.contains_key(&first.text) || is_builtin(&first.text),
            "__has_include" | "__has_include_next" => {
                let text: String = arg.iter().map(|t| &*t.text).collect();
                self.find(text.trim_matches(['"', '<', '>']), first.kind == Kind::Str, name.text.ends_with("next")).is_some()
            }
            _ => false,
        })
    }

    fn condition(&mut self, args: &[Tok], at: u32) -> Res<bool> {
        let toks = self.expand(args.to_vec().into(), false, true)?;
        let mut e = Eval { t: &toks, i: 0 };
        match e.ternary(true) {
            Ok(v) if e.i == toks.len() => Ok(v.0 != 0),
            Ok(_) => self.err(at, format!("unexpected `{}' in #if", toks[e.i].text)),
            Err(m) => self.err(at, format!("{m} in #if")),
        }
    }
}

fn is_builtin(s: &str) -> bool {
    matches!(s, "__LINE__" | "__FILE__" | "__COUNTER__" | "__DATE__" | "__TIME__" | "__has_include" | "__has_include_next")
}

fn join(toks: &[Tok]) -> String {
    let mut s = String::new();
    for (i, t) in toks.iter().enumerate() {
        if t.ws && i > 0 {
            s.push(' ');
        }
        s += &t.text;
    }
    s
}

/// #if arithmetic: 64-bit values with an unsigned flag. `live` is false in
/// operands that C does not evaluate, where division by zero is fine.
struct Eval<'a> {
    t: &'a [Tok],
    i: usize,
}
type Val = (i64, bool);

impl Eval<'_> {
    fn eat(&mut self, s: &str) -> bool {
        let hit = self.t.get(self.i).is_some_and(|t| t.is(s));
        self.i += hit as usize;
        hit
    }

    fn ternary(&mut self, live: bool) -> Res<Val> {
        let c = self.binary(0, live)?;
        if !self.eat("?") {
            return Ok(c);
        }
        let a = self.ternary(live && c.0 != 0)?;
        if !self.eat(":") {
            return Err("missing `:'".into());
        }
        let b = self.ternary(live && c.0 == 0)?;
        Ok((if c.0 != 0 { a.0 } else { b.0 }, a.1 || b.1))
    }

    fn binary(&mut self, min: usize, live: bool) -> Res<Val> {
        const LEVELS: [&[&str]; 10] =
            [&["||"], &["&&"], &["|"], &["^"], &["&"], &["==", "!="], &["<", ">", "<=", ">="], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];
        let mut l = self.unary(live)?;
        loop {
            let Some(t) = self.t.get(self.i) else { return Ok(l) };
            let Some(prec) = LEVELS.iter().position(|ops| ops.iter().any(|o| t.is(o))).filter(|&p| p >= min) else { return Ok(l) };
            self.i += 1;
            let need = match &*t.text {
                "||" => l.0 == 0,
                "&&" => l.0 != 0,
                _ => true,
            };
            let r = self.binary(prec + 1, live && need)?;
            let u = l.1 || r.1;
            let (a, b) = (l.0, r.0);
            let less = |x: i64, y: i64| if u { (x as u64) < y as u64 } else { x < y };
            let truth = |v: bool| (v as i64, false);
            l = match &*t.text {
                "||" => truth(a != 0 || b != 0),
                "&&" => truth(a != 0 && b != 0),
                "==" => truth(a == b),
                "!=" => truth(a != b),
                "<" => truth(less(a, b)),
                ">" => truth(less(b, a)),
                "<=" => truth(!less(b, a)),
                ">=" => truth(!less(a, b)),
                "|" => (a | b, u),
                "^" => (a ^ b, u),
                "&" => (a & b, u),
                "<<" => (a.wrapping_shl(b as u32), l.1),
                ">>" if l.1 => ((a as u64).wrapping_shr(b as u32) as i64, true),
                ">>" => (a.wrapping_shr(b as u32), false),
                "+" => (a.wrapping_add(b), u),
                "-" => (a.wrapping_sub(b), u),
                "*" => (a.wrapping_mul(b), u),
                _ if b == 0 && live => return Err("division by zero".into()),
                _ if b == 0 => (0, u),
                "/" if u => ((a as u64 / b as u64) as i64, u),
                "/" => (a.wrapping_div(b), u),
                _ if u => ((a as u64 % b as u64) as i64, u),
                _ => (a.wrapping_rem(b), u),
            };
        }
    }

    fn unary(&mut self, live: bool) -> Res<Val> {
        let t = self.t.get(self.i).ok_or("expression ends early")?;
        self.i += 1;
        Ok(match (t.kind, &*t.text) {
            (_, "(") => {
                let v = self.ternary(live)?;
                if !self.eat(")") {
                    return Err("missing `)'".into());
                }
                v
            }
            (_, "!") => ((self.unary(live)?.0 == 0) as i64, false),
            (_, "-") => {
                let v = self.unary(live)?;
                (v.0.wrapping_neg(), v.1)
            }
            (_, "+") => self.unary(live)?,
            (_, "~") => {
                let v = self.unary(live)?;
                (!v.0, v.1)
            }
            (Kind::Num, s) => {
                let l = s.to_lowercase().replace('\'', "");
                let hex = l.strip_prefix("0x");
                let body = hex.unwrap_or(&l).trim_end_matches(['u', 'l']);
                let suffix = &hex.unwrap_or(&l)[body.len()..];
                let v = match (hex, body.strip_prefix("0b")) {
                    (Some(_), _) => u64::from_str_radix(body, 16),
                    (_, Some(b)) => u64::from_str_radix(b, 2),
                    _ if body.len() > 1 && body.starts_with('0') => u64::from_str_radix(body, 8),
                    _ => body.parse(),
                }
                .map_err(|_| format!("bad integer `{s}'"))?;
                (v as i64, suffix.contains('u') || v > i64::MAX as u64)
            }
            (Kind::Char, s) => {
                let inner: Vec<char> = s[s.find('\'').unwrap() + 1..s.len() - 1].chars().collect();
                let v = match inner[..] {
                    ['\\', 'x', ..] => i64::from_str_radix(&inner[2..].iter().collect::<String>(), 16).unwrap_or(0),
                    ['\\', '0'..='7', ..] => i64::from_str_radix(&inner[1..].iter().collect::<String>(), 8).unwrap_or(0),
                    ['\\', c] => match c {
                        'n' => 10,
                        't' => 9,
                        'r' => 13,
                        'a' => 7,
                        'b' => 8,
                        'f' => 12,
                        'v' => 11,
                        c => c as i64,
                    },
                    [c, ..] => c as i64,
                    [] => return Err("empty character constant".into()),
                };
                (v, false)
            }
            (Kind::Ident, _) => (0, false),
            (_, s) => return Err(format!("unexpected `{s}'")),
        })
    }
}

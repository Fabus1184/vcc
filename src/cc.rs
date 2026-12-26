//! The front end: parses and type-checks C, lays out all data, and turns every
//! function into a self-contained task for the model. Function bodies stay C.
use crate::f80::F80;
use crate::flow::{Callee, Facts};
use crate::pp::{CTok, Kind};
use crate::low::{self, Addr, Low, Text};
use crate::types::*;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

type Res<T> = Result<T, String>;

/// A translation unit, ready for the model.
pub struct Module {
    /// Assembly for all global data.
    pub data: String,
    pub funcs: Vec<Task>,
    pub warnings: Vec<String>,
    /// The whole file as low-level C, for people and other compilers.
    pub low: String,
}

/// One function to compile.
pub struct Task {
    pub name: String,
    pub global: bool,
    /// What the model gets to read.
    pub prompt: String,
    /// Length of the low-level C in it.
    pub lines: usize,
    /// Assembly around the model's: the frame with all parameters stored, and the way out.
    pub enter: String,
    pub leave: String,
    /// Assembly for the constants the function uses.
    pub constants: String,
    /// Symbols from outside the function that it may use.
    pub symbols: BTreeSet<String>,
    pub frame: Vec<Region>,
    pub facts: Facts,
}

/// Where a variable is in the stack frame.
pub struct Region {
    /// From %rbp.
    pub at: i64,
    pub size: i64,
    pub name: String,
    /// One number or address, not an array or struct.
    pub scalar: bool,
}


#[derive(Clone)]
enum Entity {
    Typedef(Ty),
    Enum(i64),
    /// Index into `globals`.
    Global(usize),
    /// With its name in the low-level C, where every name is used once per function.
    Local(Ty, Rc<str>),
}

#[derive(Default)]
struct Scope {
    names: HashMap<Rc<str>, Entity>,
    tags: HashMap<Rc<str>, Ty>,
}

struct Global {
    /// Name in the assembly.
    sym: String,
    ty: Ty,
    is_static: bool,
    defined: bool,
    tentative: bool,
    align: u64,
    data: Option<Data>,
}

/// Initialised bytes and the addresses in them.
#[derive(Default)]
struct Data {
    bytes: Vec<u8>,
    relocs: BTreeMap<u64, (String, i64)>,
}

#[derive(Clone, Debug)]
enum Val {
    I(i64),
    F(f64),
    /// A long double that no double can hold.
    L(F80),
    A(String, i64),
}

/// What is known about an expression.
#[derive(Clone)]
struct Ex {
    ty: Ty,
    lval: bool,
    bits: Option<u32>,
    /// First bit of a bit-field.
    shift: u32,
    v: Option<Val>,
    /// Address of an lvalue with static storage; no symbol means an absolute address.
    at: Option<(Option<String>, i64)>,
    /// As low-level C: the value, or the place of an lvalue or struct.
    low: Low,
    /// The same if nobody needs the value.
    effect: Option<String>,
    /// A call that returns a struct, without a place for it.
    call: Option<String>,
    /// Code for a line of its own, and what is left of the expression after it.
    first: Option<(String, Addr)>,
}

/// Everything a function body refers to.
#[derive(Default)]
struct Body {
    ret: Option<Ty>,
    /// Source spelling, bytes, element size.
    strings: Vec<(String, Vec<u8>, u64)>,
    floats: Vec<(String, Vec<u8>)>,
    /// Structs that travel by value.
    records: Vec<Ty>,
    globals: BTreeMap<String, usize>,
    labels: HashSet<Rc<str>>,
    gotos: Vec<(Rc<str>, usize)>,
    /// What needs space in the stack frame, and the token that declares it.
    locals: Vec<(usize, String, Ty, u64)>,
    /// Their names, and all names taken.
    names: HashMap<usize, Rc<str>>,
    taken: HashSet<String>,
    /// The low-level C so far.
    text: String,
    /// The same for a C compiler, which has other ways to pass structs.
    c_text: String,
    depth: usize,
    /// Goes in front of the next line.
    prefix: String,
    varargs: bool,
    /// Room for the arguments of any one call that travel on the stack.
    outgoing: u64,
    loops: u32,
    switches: u32,
}

struct Func2 {
    global: usize,
    /// The parameters with their low-level names.
    sig: Func,
    body: Body,
}

#[derive(Default)]
struct Spec {
    typedef: bool,
    ext: bool,
    stat: bool,
    inline: bool,
    align: u64,
}

struct Parser {
    t: Vec<CTok>,
    i: usize,
    scopes: Vec<Scope>,
    globals: Vec<Global>,
    body: Option<Body>,
    funcs: Vec<Func2>,
    /// Globals that initialisers of global data point to.
    roots: BTreeSet<usize>,
    /// Inside sizeof and friends nothing is recorded as used.
    unevaluated: u32,
    /// Inside something that may run never or many times, like the right side of `&&`.
    maybe: u32,
    anon: usize,
    va_list: Ty,
    warnings: Vec<String>,
    /// Where the value being initialised goes, the code for it (and whether it only stores 0),
    /// the bytes that covers, and whether the rest must be cleared.
    init: Init,
}

#[derive(Default)]
struct Init {
    to: Option<Addr>,
    code: Vec<(String, bool)>,
    bytes: u64,
    clear: bool,
}

const KEYWORDS: &str = " auto break case char const continue default do double else enum extern float for goto if inline int long register restrict return short signed sizeof static struct switch typedef union unsigned void volatile while _Alignas _Alignof _Atomic _Bool _Complex _Generic _Noreturn _Static_assert _Thread_local __inline __inline__ __restrict __restrict__ __const __const__ __volatile__ __volatile __signed__ __signed __attribute__ __attribute __asm__ __asm asm __typeof__ __typeof typeof __alignof__ __extension__ __int128 ";
const TYPE_WORDS: &str = " auto char const double enum extern float inline int long register restrict short signed static struct typedef union unsigned void volatile _Alignas _Atomic _Bool _Complex _Noreturn _Thread_local __inline __inline__ __restrict __restrict__ __const __const__ __volatile__ __volatile __signed__ __signed __attribute__ __attribute __typeof__ __typeof typeof __extension__ __int128 ";

fn listed(list: &str, w: &str) -> bool {
    list.contains(&format!(" {w} "))
}

/// Binary operators, weakest first.
const LEVELS: [&[&str]; 10] =
    [&["||"], &["&&"], &["|"], &["^"], &["&"], &["==", "!="], &["<", ">", "<=", ">="], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];

fn wrap(v: i64, t: &Ty) -> i64 {
    match *t.k {
        K::Bool => (v != 0) as i64,
        K::Int { size: 1, signed: true, .. } => v as i8 as i64,
        K::Int { size: 1, .. } => v as u8 as i64,
        K::Int { size: 2, signed: true, .. } => v as i16 as i64,
        K::Int { size: 2, .. } => v as u16 as i64,
        K::Int { size: 4, signed: true, .. } => v as i32 as i64,
        K::Int { size: 4, .. } => v as u32 as i64,
        _ => v,
    }
}

fn long_double(x: F80) -> Val {
    let f = x.to_double();
    if F80::double(f) == x { Val::F(f) } else { Val::L(x) }
}

/// A floating-point constant in memory.
fn float_bytes(v: &Val, size: u64) -> Vec<u8> {
    match (v, size) {
        (Val::L(x), _) => x.bytes(),
        (Val::F(f), 16) => F80::double(*f).bytes(),
        (Val::F(f), 4) => (*f as f32).to_le_bytes().to_vec(),
        (Val::F(f), _) => f.to_le_bytes().to_vec(),
        _ => vec![0; size as usize],
    }
}

/// Constant conversion.
fn convert(v: Option<Val>, from: &Ty, to: &Ty) -> Option<Val> {
    Some(match (v?, to.is_float()) {
        (Val::F(f), true) => Val::F(if to.size() == Some(4) { f as f32 as f64 } else { f }),
        (Val::F(f), false) if matches!(*to.k, K::Bool) => Val::I((f != 0.0) as i64),
        (Val::F(f), false) if to.size() == Some(8) && !to.is_signed() => Val::I(f as u64 as i64),
        (Val::F(f), false) => Val::I(wrap(f as i64, to)),
        (Val::L(x), true) => match to.size() {
            Some(16) => Val::L(x),
            Some(4) => Val::F(x.to_float() as f64),
            _ => Val::F(x.to_double()),
        },
        (Val::L(_), false) if matches!(*to.k, K::Bool) => Val::I(1),
        (Val::L(x), false) => Val::I(wrap(x.to_int(), to)),
        (Val::I(i), true) if to.size() == Some(16) => long_double(if from.size() == Some(8) && !from.is_signed() { F80::int(i as u64) } else { F80::signed(i) }),
        (Val::I(i), true) => {
            let f = if from.size() == Some(8) && !from.is_signed() { i as u64 as f64 } else { i as f64 };
            Val::F(if to.size() == Some(4) { if from.is_signed() || from.size() != Some(8) { i as f32 as f64 } else { i as u64 as f32 as f64 } } else { f })
        }
        (Val::I(i), false) => Val::I(wrap(i, to)),
        (Val::A(..), _) if matches!(*to.k, K::Bool) => Val::I(1),
        (Val::A(s, o), false) if to.size() == Some(8) => Val::A(s, o),
        (Val::A(..), _) => return None,
    })
}

fn rvalue(ty: Ty, v: Option<Val>) -> Ex {
    let low = match &v {
        Some(Val::I(i)) if ty.pointee().is_some() => Low::Addr(Addr::new((format!("(void *){i}"), low::UNARY))),
        Some(Val::I(i)) => { let (s, p) = low::number(*i, &ty); Low::Text(s, p) }
        _ => Low::Text(String::new(), low::POST),
    };
    Ex { ty, lval: false, bits: None, shift: 0, v, at: None, low, effect: None, call: None, first: None }
}

impl Ex {
    /// Give it its text, unless it is a constant and has it already.
    fn low(self, (s, p): Text) -> Ex {
        if let Some(Val::I(_)) = self.v {
            return self;
        }
        let low = match &*self.ty.k {
            K::Ptr(_) | K::Rec(_) => Low::Addr(Addr::new((s, p))),
            _ => Low::Text(s, p),
        };
        Ex { low, ..self }
    }
    fn addr(self, a: Addr) -> Ex {
        Ex { low: Low::Addr(a), ..self }
    }
    fn place(&self) -> Addr {
        match &self.low {
            Low::Addr(a) => a.clone(),
            Low::Text(s, p) => Addr::new((s.clone(), *p)),
        }
    }
    /// The text of a value; for structs that of their address.
    fn text(&self) -> Text {
        match (&self.low, &self.v) {
            (Low::Addr(_), Some(Val::I(i))) => low::number(*i, &if *i as i32 as i64 == *i { int_(true) } else { long(true) }),
            (Low::Addr(a), _) => a.pointer(),
            (Low::Text(s, p), _) => (s.clone(), *p),
        }
    }
    fn is_literal(&self) -> bool {
        matches!(&self.low, Low::Text(s, _) if low::is_literal(s))
    }
}

/// The parts of a struct that travel in registers: where in memory, and the register.
fn parts(t: &Ty, at: &Addr, regs: &[String]) -> Vec<(String, String)> {
    let size = t.size().unwrap_or(0);
    let part = |(i, r): (usize, &String)| {
        let (off, sse) = (i as u64 * 8, r.starts_with('x'));
        let n = (size - off).min(8);
        let name = match (n, sse) {
            (8, true) => "double",
            (4, true) => "float",
            (8, _) => "long",
            (4, _) => "int",
            (2, _) => "short",
            (1, _) => "char",
            _ => return (format!("{n} bytes at {}", at.plus(off).pointer().0), format!("%{r}")),
        };
        (at.plus(off).object(name).0, if sse { format!("%{r}") } else { sub_reg(r, n) })
    };
    regs.iter().enumerate().map(part).collect()
}

/// The registers a struct is returned in.
fn result_regs(t: &Ty) -> Option<Vec<String>> {
    let (mut i, mut x) = (["rax", "rdx"].iter(), ["xmm0", "xmm1"].iter());
    Some(classes(t)?.iter().map(|&sse| if sse { x.next() } else { i.next() }.unwrap().to_string()).collect())
}

/// `address = call` for a struct, for C and in single steps for the model.
fn store_result(t: &Ty, to: &Addr, call: &str) -> String {
    let (a, name) = (to.pointer(), low::passed(t));
    let c = format!("{} = {call}", whole(t, &a));
    match result_regs(t) {
        _ if !low::pure(&a.0) => c,
        Some(regs) => {
            let stores: Vec<String> = parts(t, to, &regs).into_iter().map(|(m, r)| format!("{m} = {r}")).collect();
            low::both(&c, &format!("{call}, {}/*{name}*/", stores.join(", ")))
        }
        None => {
            // The first argument is the address for the result.
            let args = low::arguments(call);
            let (f, rest) = (&call[..args], &call[args..]);
            low::both(&c, &format!("{f}{}/*for the {name}*/{}{rest}", low::paren(&a, low::ASSIGN), if rest == ")" { "" } else { ", " }))
        }
    }
}

/// `*(struct s *)address`, the one way structs are still mentioned.
fn whole(t: &Ty, a: &Text) -> String {
    format!("*({} *){}", low::passed(t), low::paren(a, low::UNARY))
}

/// Characters of a literal without prefix and quotes, escapes resolved.
/// The flag marks numeric escapes, which are not encoded as UTF-8.
fn unescape(text: &str) -> Vec<(u32, bool)> {
    let start = text.find(['"', '\'']).unwrap() + 1;
    let c: Vec<char> = text[start..text.len() - 1].chars().collect();
    let (mut out, mut i) = (vec![], 0);
    while i < c.len() {
        if c[i] != '\\' || i + 1 == c.len() {
            out.push((c[i] as u32, false));
            i += 1;
            continue;
        }
        i += 1;
        let number = |i: &mut usize, radix: u32, max: usize| {
            let (mut v, mut n) = (0u32, 0);
            while let Some(d) = c.get(*i).and_then(|c| c.to_digit(radix)).filter(|_| n < max) {
                v = v.wrapping_mul(radix).wrapping_add(d);
                *i += 1;
                n += 1;
            }
            v
        };
        let v = match c[i] {
            '0'..='7' => (number(&mut i, 8, 3), true),
            'x' => {
                i += 1;
                (number(&mut i, 16, usize::MAX), true)
            }
            'u' | 'U' => {
                let n = if c[i] == 'u' { 4 } else { 8 };
                i += 1;
                (number(&mut i, 16, n), false)
            }
            ch => {
                i += 1;
                let v = match ch {
                    'n' => 10,
                    't' => 9,
                    'r' => 13,
                    'a' => 7,
                    'b' => 8,
                    'f' => 12,
                    'v' => 11,
                    'e' => 27,
                    ch => ch as u32,
                };
                (v, false)
            }
        };
        out.push(v);
    }
    out
}

/// Element size of a string or character literal.
fn literal_width(text: &str) -> u64 {
    match text.as_bytes() {
        [b'L' | b'U', ..] => 4,
        [b'u', b'8', ..] => 1,
        [b'u', ..] => 2,
        _ => 1,
    }
}

pub fn compile(tokens: Vec<CTok>) -> Res<Module> {
    let field = |n: &str, ty: Ty, off| Field { name: Some(n.into()), ty, off, bits: None };
    let fields = vec![field("gp_offset", int_(false), 0), field("fp_offset", int_(false), 4), field("overflow_arg_area", ptr(void()), 8), field("reg_save_area", ptr(void()), 16)];
    let tag = Record { name: "struct __va_list_tag".into(), union: false, body: RefCell::new(Some(Layout { size: 24, align: 8, fields })) };
    let mut p = Parser {
        t: tokens,
        i: 0,
        scopes: vec![Scope::default()],
        globals: vec![],
        body: None,
        funcs: vec![],
        roots: BTreeSet::new(),
        unevaluated: 0,
        maybe: 0,
        anon: 0,
        va_list: ty(K::Array(ty(K::Rec(Rc::new(tag))), Some(1))),
        warnings: vec![],
        init: Init::default(),
    };
    while p.i < p.t.len() {
        if !p.eat(";") {
            p.external()?;
        }
    }
    Ok(p.finish())
}

impl Parser {
    // ----- tokens and messages

    fn place(&self, i: usize, kind: &str, msg: &str) -> String {
        let Some(t) = self.t.get(i).or(self.t.last()) else { return format!("{kind}: {msg}") };
        let show = |l: &str| {
            let code = l.trim_start();
            // Point at the token, if it is there and did not come out of a macro.
            let (mut col, mut caret) = (0, String::new());
            for (at, c) in l.char_indices() {
                if col == t.col && l[at..].starts_with(&*t.text) && l.len() - at <= code.len() {
                    let before: String = l[l.len() - code.len()..at].chars().map(|c| if c == '\t' { c } else { ' ' }).collect();
                    caret = format!("\n    {before}^{}", "~".repeat(t.text.chars().count() - 1));
                    break;
                }
                col += if c == '\t' { 4 } else { 1 };
            }
            format!("\n    {}{caret}", code.trim_end())
        };
        let line = std::fs::read(&*t.file).ok().and_then(|b| String::from_utf8_lossy(&b).lines().nth(t.line as usize - 1).map(show));
        format!("{}:{}: {kind}: {msg}{}", t.file, t.line, line.unwrap_or_default())
    }
    fn err<T>(&self, msg: impl AsRef<str>) -> Res<T> {
        self.err_at(self.i, msg)
    }
    fn err_at<T>(&self, i: usize, msg: impl AsRef<str>) -> Res<T> {
        Err(self.place(i, "error", msg.as_ref()))
    }
    fn warn(&mut self, i: usize, msg: impl AsRef<str>) {
        if !self.t[i.min(self.t.len() - 1)].system {
            let w = self.place(i, "warning", msg.as_ref());
            if !self.warnings.contains(&w) {
                self.warnings.push(w);
            }
        }
    }
    fn text(&self, n: usize) -> &str {
        match self.t.get(self.i + n) {
            Some(t) if matches!(t.kind, Kind::Punct | Kind::Ident) => &t.text,
            _ => "",
        }
    }
    fn is(&self, s: &str) -> bool {
        self.text(0) == s
    }
    fn eat(&mut self, s: &str) -> bool {
        let hit = self.is(s);
        self.i += hit as usize;
        hit
    }
    fn want(&mut self, s: &str) -> Res<()> {
        if self.eat(s) {
            return Ok(());
        }
        let got = self.t.get(self.i).map_or("end of file".into(), |t| format!("`{}'", t.text));
        // A missing semicolon belongs to the line before.
        let at = if s == ";" && self.i > 0 { self.i - 1 } else { self.i };
        self.err_at(at, format!("expected `{s}' before {got}"))
    }
    fn ident(&mut self) -> Option<Rc<str>> {
        let t = self.t.get(self.i)?;
        if t.kind != Kind::Ident || listed(KEYWORDS, &t.text) {
            return None;
        }
        self.i += 1;
        Some(self.t[self.i - 1].text.clone())
    }
    fn skip_parens(&mut self) -> Res<()> {
        let mut depth = 0;
        loop {
            match self.text(0) {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ if self.i >= self.t.len() => return self.err("missing `)'"),
                _ => {}
            }
            self.i += 1;
            if depth == 0 {
                return Ok(());
            }
        }
    }
    /// Attributes and asm labels, which are skipped. Returns whether `packed` was among them.
    fn attributes(&mut self) -> Res<bool> {
        let mut packed = false;
        loop {
            match self.text(0) {
                "__attribute__" | "__attribute" => {
                    self.i += 1;
                    let start = self.i;
                    self.skip_parens()?;
                    // Most attributes are hints. These change what the program does.
                    let strong = ["aligned", "alias", "cleanup", "constructor", "destructor", "mode", "section", "vector_size", "weak"];
                    if let Some(t) = self.t[start..self.i].iter().find(|t| !t.system && strong.contains(&t.text.trim_matches('_'))) {
                        return self.err_at(start, format!("attribute `{}' is not supported{}", t.text, if t.text.contains("aligned") { " (use _Alignas)" } else { "" }));
                    }
                    packed |= self.t[start..self.i].iter().any(|t| matches!(&*t.text, "packed" | "__packed__"));
                }
                "__asm__" | "__asm" | "asm" => return self.err("inline assembly and asm names are not supported"),
                "[" if self.text(1) == "[" => {
                    while !(self.is("]") && self.text(1) == "]") {
                        self.i += 1;
                        if self.i >= self.t.len() {
                            return self.err("missing `]]'");
                        }
                    }
                    self.i += 2;
                }
                _ => return Ok(packed),
            }
        }
    }

    // ----- names

    fn lookup(&self, name: &str) -> Option<&Entity> {
        self.scopes.iter().rev().find_map(|s| s.names.get(name))
    }
    fn bind(&mut self, name: &Rc<str>, e: Entity) {
        self.scopes.last_mut().unwrap().names.insert(name.clone(), e);
    }
    fn recording(&mut self) -> Option<&mut Body> {
        if self.unevaluated > 0 { None } else { self.body.as_mut() }
    }
    /// Remember a struct that is passed by value.
    fn by_value(&mut self, t: &Ty) {
        if let (Some(r), Some(b)) = (t.record(), self.recording()) {
            if !b.records.iter().any(|x| Rc::ptr_eq(x.record().unwrap(), r)) {
                b.records.push(t.clone());
            }
        }
    }

    // ----- low-level C

    /// A line of the function.
    fn emit(&mut self, line: &str) {
        let b = self.body.as_mut().unwrap();
        let prefix = std::mem::take(&mut b.prefix);
        b.text += &format!("{}{prefix}{line}\n", "    ".repeat(b.depth));
    }
    /// What `f` emits, taken out of the function's text.
    fn captured(&mut self, depth: usize, f: impl FnOnce(&mut Self) -> Res<()>) -> Res<String> {
        let b = self.body.as_mut().unwrap();
        let old = (std::mem::take(&mut b.text), std::mem::replace(&mut b.depth, depth), std::mem::take(&mut b.prefix));
        let r = f(self);
        let b = self.body.as_mut().unwrap();
        let text = std::mem::replace(&mut b.text, old.0);
        (b.depth, b.prefix) = (old.1, old.2);
        r.map(|_| text)
    }
    /// A statement in braces that are open already; the caller closes them.
    fn block(&mut self, f: impl FnOnce(&mut Self) -> Res<()>) -> Res<()> {
        self.body.as_mut().unwrap().depth += 1;
        self.scoped(f)?;
        let b = self.body.as_mut().unwrap();
        b.depth -= 1;
        if b.text.ends_with(":\n") {
            b.text.insert(b.text.len() - 1, ';');
        }
        Ok(())
    }
    fn emit_label(&mut self, label: &str) {
        self.body.as_mut().unwrap().depth -= 1;
        self.emit(label);
        self.body.as_mut().unwrap().depth += 1;
    }
    fn effect(&mut self, e: &Ex) -> String {
        if let Some(s) = &e.effect {
            return s.clone();
        }
        self.value(e.clone()).text().0
    }
    fn emit_effect(&mut self, e: &Ex) {
        let s = self.effect(e);
        if !low::pure(&s) || s.contains("volatile") {
            self.emit(&format!("{s};"));
        }
    }

    /// The name of something local in the low-level C, by the token that declares it.
    fn name(&mut self, at: usize, name: &str) -> Rc<str> {
        let globals = &self.scopes[0].names;
        let Some(b) = self.body.as_mut() else { return name.into() };
        if let Some(n) = b.names.get(&at) {
            return n.clone();
        }
        let free = |n: &String| !b.taken.contains(n) && !globals.contains_key(n.as_str());
        let n = std::iter::once(name.to_string()).chain((2..).map(|i| format!("{name}_{i}"))).find(free).unwrap();
        b.taken.insert(n.clone());
        b.names.insert(at, n.as_str().into());
        n.into()
    }
    /// A variable of our own.
    fn temporary(&mut self, at: usize, name: &str, t: &Ty) -> Res<Rc<str>> {
        // Not the number of any declaration: only a parenthesis or an operator is at `at`.
        let n = self.name(at, name);
        self.local(at, n.to_string(), t, 0)?;
        Ok(n)
    }

    /// `e` as a value of type `t`, with a cast wherever the machine has to do something.
    fn to(&mut self, e: &Ex, t: &Ty) -> Text {
        let e = self.value(e.clone());
        let text = e.text();
        if !t.is_scalar() || !e.ty.is_scalar() {
            return text;
        }
        let cast = |s: &Text| (format!("({}){}", low::scalar(&t.unqual()).unwrap(), low::paren(s, low::UNARY)), low::UNARY);
        let (from, to) = (e.ty.size().unwrap_or(8), t.size().unwrap_or(8));
        if matches!(*t.k, K::Bool) {
            let truth = [0, 1, 5, 6].map(|l| low::BINARY + l).contains(&text.1) || text.0.starts_with('!');
            return match e.v {
                Some(Val::I(i)) => low::number((i != 0) as i64, t),
                _ if truth || matches!(*e.ty.k, K::Bool) => text,
                _ => low::binary("!=", 5, &text, &("0".into(), low::POST)),
            };
        }
        if t.pointee().is_some() {
            return match e.v {
                _ if e.ty.pointee().is_some() => text,
                Some(Val::I(_)) => text,
                _ if from < 8 => (format!("(void *)(long){}", low::paren(&text, low::UNARY)), low::UNARY),
                _ => (format!("(void *){}", low::paren(&text, low::UNARY)), low::UNARY),
            };
        }
        if let Some(Val::F(f)) = convert(e.v.clone(), &e.ty, t).filter(|_| t.is_float()) {
            // The constant is known, so nothing has to be converted when the program runs.
            if matches!(e.v, Some(Val::I(_))) || e.is_literal() && from != to {
                if f.is_finite() && (to <= 8 || f.abs() < 1e15 && f.fract() == 0.0) {
                    return self.float(f, to);
                }
            }
        }
        if t.is_int() && e.ty.is_int() {
            if let Some(Val::I(v)) = e.v {
                let same = wrap(v, t) == v && (from == to || from <= 4 && to <= 4) && e.ty.is_signed() == t.is_signed();
                return if same { text } else { low::number(wrap(v, t), t) };
            }
            return if from == to || from < to && to <= 4 { text } else { cast(&text) };
        }
        if t.is_float() && e.ty.is_float() && from == to { text } else { cast(&text) }
    }
    /// A floating-point constant.
    fn float(&mut self, f: f64, size: u64) -> Text {
        let name = match size {
            4 => format!("{:?}f", f as f32),
            16 => format!("{f:?}L"),
            _ => format!("{f:?}"),
        };
        let bytes = float_bytes(&Val::F(f), size);
        let p = if name.starts_with('-') { low::UNARY } else { low::POST };
        self.known_float(&name, bytes);
        (name, p)
    }
    fn known_float(&mut self, name: &str, bytes: Vec<u8>) {
        if let Some(b) = self.recording().filter(|b| !b.floats.iter().any(|f| f.0 == name)) {
            b.floats.push((name.to_string(), bytes));
        }
    }
    /// A pointer that must be a `void *`.
    fn untyped(e: &Ex) -> Text {
        match &e.low {
            Low::Addr(a) if a.typed() => (format!("(void *){}", low::paren(&e.text(), low::UNARY)), low::UNARY),
            _ => e.text(),
        }
    }

    /// The storage unit of a bit-field, its type while calculating, and that type's bits.
    fn unit(e: &Ex, a: &Addr) -> (String, &'static str, u32) {
        let (name, wide, n) = match e.ty.size() {
            Some(1) => ("unsigned char", "unsigned int", 32),
            Some(2) => ("unsigned short", "unsigned int", 32),
            Some(8) => ("unsigned long", "unsigned long", 64),
            _ => ("unsigned int", "unsigned int", 32),
        };
        (low::paren(&a.object(name), low::UNARY), wide, n)
    }
    fn read_bits(e: &Ex, a: &Addr) -> Text {
        let ((u, wide, n), w, s) = (Self::unit(e, a), e.bits.unwrap(), e.shift);
        let l = if n == 64 { "l" } else { "" };
        let int = if w < 32 && n == 64 { "(int)" } else { "" };
        let shifted = |op: &str, by: u32, x: String| if by == 0 { x } else { format!("({x} {op} {by})") };
        if e.ty.is_signed() {
            let (up, down) = (n - s - w, n - w);
            let signed = if n == 64 { "long" } else { "int" };
            let x = shifted("<<", up, if u.starts_with(&format!("*({wide}")) { u } else { format!("({wide}){u}") });
            return match (down, int) {
                (0, _) => (format!("({signed}){x}"), low::UNARY),
                (_, "") => (format!("({signed}){x} >> {down}"), low::BINARY + 7),
                _ => (format!("(int)(({signed}){x} >> {down})"), low::UNARY),
            };
        }
        let mask = if w == 64 { u64::MAX } else { (1 << w) - 1 };
        let x = format!("{} & {mask:#x}u{l}", shifted(">>", s, u));
        if w < 32 { (format!("(int)({x})"), low::UNARY) } else { (x, low::BINARY + 4) }
    }
    /// Store into a bit-field: the code, and the value it then has.
    fn write_bits(&mut self, e: &Ex, v: &Ex, at: usize) -> Res<(String, Text)> {
        let mut a = e.place();
        let mut before = String::new();
        if !low::pure(&a.pointer().0) {
            let t = self.temporary(at, "tmp", &ptr(void()))?;
            before = format!("{t} = {}, ", a.pointer().0);
            a = Addr::new((t.to_string(), low::POST));
        }
        let ((u, wide, n), w, s) = (Self::unit(e, &a), e.bits.unwrap(), e.shift);
        let l = if n == 64 { "l" } else { "" };
        let mask = if w == 64 { u64::MAX } else { (1 << w) - 1 };
        let keep = !(mask << s) & if n == 64 { u64::MAX } else { u32::MAX as u64 };
        let e_ty = e.ty.unqual();
        let v = self.value(v.clone());
        let new = match convert(v.v.clone(), &v.ty, &e_ty) {
            Some(Val::I(v)) => format!("{:#x}u{l}", (v as u64 & mask) << s),
            _ => {
                let x = self.to(&v, &e_ty);
                let x = format!("({wide}){} & {mask:#x}u{l}", low::paren(&x, low::UNARY));
                if s == 0 { format!("({x})") } else { format!("(({x}) << {s})") }
            }
        };
        Ok((format!("{before}{u} = ({u} & {keep:#x}u{l}) | {new}"), Self::read_bits(e, &a)))
    }
    /// Put the first step of `e` on a line of its own, if it is certain to run once.
    /// C leaves the order open, except where `maybe` is set.
    fn settle(&mut self, mut e: Ex) -> Ex {
        if self.maybe > 0 || self.unevaluated > 0 || self.body.is_none() {
            return e;
        }
        if let Some((code, rest)) = e.first.take() {
            self.emit(&format!("{code};"));
            (e.low, e.effect, e.call) = (Low::Addr(rest), Some(String::new()), None);
        }
        e
    }
    fn maybe<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        self.maybe += 1;
        let r = f(self);
        self.maybe -= 1;
        r
    }
    /// Copy a struct, or let a call store its result directly.
    fn copy(&mut self, to: &Addr, e: &Ex) -> String {
        match &e.call {
            Some(c) => store_result(&e.ty, to, c),
            None => format!("__copy({}, {}, {})", low::paren(&to.pointer(), low::ASSIGN), low::paren(&e.text(), low::ASSIGN), e.ty.size().unwrap_or(0)),
        }
    }
    /// The result of `call`: structs need a place.
    fn result(&mut self, t: &Ty, call: String, at: usize) -> Res<Ex> {
        let e = rvalue(t.clone(), None);
        if t.record().is_none() {
            return Ok(e.low((call, low::POST)));
        }
        self.by_value(t);
        let tmp = self.temporary(at, "tmp", t)?;
        let place = Addr::variable(&tmp, t);
        let code = store_result(t, &place, &call);
        let e = e.low((format!("({code}, {tmp})"), low::POST));
        Ok(Ex { effect: Some(code.clone()), call: Some(call), first: Some((code, place)), ..e })
    }

    fn is_type(&self, n: usize) -> bool {
        let w = self.text(n);
        if w.is_empty() || listed(TYPE_WORDS, w) {
            return !w.is_empty();
        }
        self.t[self.i + n].kind == Kind::Ident && (w == "__builtin_va_list" || matches!(self.lookup(w), Some(Entity::Typedef(_))))
    }

    // ----- declarations

    fn specifiers(&mut self) -> Res<(Spec, Ty)> {
        let start = self.i;
        let mut s = Spec::default();
        let mut found: Option<Ty> = None;
        let mut words: Vec<String> = vec![];
        let (mut konst, mut vol) = (false, false);
        loop {
            self.attributes()?;
            let w = self.text(0).to_string();
            match w.as_str() {
                "typedef" => s.typedef = true,
                "extern" => s.ext = true,
                "static" => s.stat = true,
                "inline" | "__inline" | "__inline__" => s.inline = true,
                "const" | "__const" | "__const__" => konst = true,
                "volatile" | "__volatile__" | "__volatile" => vol = true,
                "restrict" | "__restrict" | "__restrict__" | "register" | "auto" | "_Noreturn" | "__extension__" => {}
                "_Thread_local" => return self.err("thread-local variables are not supported"),
                "_Atomic" => return self.err("_Atomic is not supported"),
                "_Complex" => return self.err("complex numbers are not supported"),
                "__int128" => return self.err("__int128 is not supported"),
                "_Alignas" => {
                    self.i += 1;
                    self.want("(")?;
                    let a = if self.is_type(0) { self.type_name()?.align() } else { self.constant()? as u64 };
                    self.want(")")?;
                    if a != 0 && !a.is_power_of_two() {
                        return self.err("alignment must be a power of 2");
                    }
                    s.align = s.align.max(a);
                    continue;
                }
                "void" | "char" | "short" | "int" | "long" | "float" | "double" | "signed" | "__signed__" | "__signed" | "unsigned" | "_Bool" => {
                    if found.is_some() {
                        return self.err("two types in one declaration");
                    }
                    words.push(w.trim_matches('_').to_string());
                }
                "struct" | "union" => {
                    found = Some(self.record()?);
                    continue;
                }
                "enum" => {
                    found = Some(self.enumeration()?);
                    continue;
                }
                "typeof" | "__typeof" | "__typeof__" => {
                    self.i += 1;
                    self.want("(")?;
                    self.unevaluated += 1;
                    let t = if self.is_type(0) { self.type_name()? } else { self.expr()?.ty };
                    self.unevaluated -= 1;
                    self.want(")")?;
                    found = Some(t);
                    continue;
                }
                "__builtin_va_list" if found.is_none() && words.is_empty() => found = Some(self.va_list.clone()),
                _ => match self.lookup(&w) {
                    Some(Entity::Typedef(t)) if found.is_none() && words.is_empty() && self.t[self.i].kind == Kind::Ident => {
                        found = Some(t.clone());
                    }
                    _ => break,
                },
            }
            self.i += 1;
        }
        let mut t = match found {
            Some(t) if words.is_empty() => t,
            Some(_) => return self.err_at(start, "two types in one declaration"),
            None => {
                words.sort();
                let w = words.join(" ");
                let unsigned = w.contains("unsigned");
                let rest: Vec<&str> = words.iter().map(|s| s.as_str()).filter(|w| !matches!(*w, "signed" | "unsigned" | "int")).collect();
                match (rest.join(" ").as_str(), w.contains("signed")) {
                    ("", _) if words.is_empty() => return self.err_at(start, format!("expected a type before `{}'", self.t.get(start).map_or("", |t| &t.text))),
                    ("", _) => int_(!unsigned),
                    ("char", false) => char_(),
                    ("char", _) => if unsigned { uchar() } else { schar() },
                    ("short", _) => short(!unsigned),
                    ("long", _) => long(!unsigned),
                    ("long long", _) => llong(!unsigned),
                    ("void", false) => void(),
                    ("Bool", false) => ty(K::Bool),
                    ("float", false) => float(4),
                    ("double", false) => float(8),
                    ("double long", false) => float(16),
                    _ => return self.err_at(start, format!("`{w}' is not a type")),
                }
            }
        };
        t.konst |= konst;
        t.vol |= vol;
        Ok((s, t))
    }

    fn tagged(&mut self, tag: &Option<Rc<str>>, define: bool) -> Option<Ty> {
        let tag = tag.as_ref()?;
        if define { self.scopes.last().unwrap().tags.get(tag).cloned() } else { self.scopes.iter().rev().find_map(|s| s.tags.get(tag)).cloned() }
    }

    fn record(&mut self) -> Res<Ty> {
        let union = self.is("union");
        self.i += 1;
        let mut packed = self.attributes()?;
        let tag = self.ident();
        packed |= self.attributes()?;
        let define = self.is("{");
        // `struct x;` declares a new one in this scope.
        let old = self.tagged(&tag, define || self.is(";"));
        let kind = if union { "union" } else { "struct" };
        let t = match old {
            Some(t) if t.record().is_some_and(|r| r.union == union) => t,
            Some(_) => return self.err(format!("`{}' is another kind of tag", tag.unwrap())),
            None => {
                let name = match &tag {
                    Some(t) => format!("{kind} {t}"),
                    None if define => {
                        self.anon += 1;
                        format!("{kind} unnamed{}", self.anon)
                    }
                    None => return self.err(format!("expected a name or `{{' after `{kind}'")),
                };
                let t = ty(K::Rec(Rc::new(Record { name, union, body: RefCell::new(None) })));
                if let Some(tag) = tag {
                    self.scopes.last_mut().unwrap().tags.insert(tag, t.clone());
                }
                t
            }
        };
        if !define {
            return Ok(t);
        }
        let r = t.record().unwrap().clone();
        if r.body.borrow().is_some() {
            return self.err(format!("`{}' is defined twice", r.name));
        }
        self.i += 1;
        let (mut fields, mut align): (Vec<Field>, u64) = (vec![], 1);
        while !self.eat("}") {
            if self.static_assert()? || self.eat(";") {
                continue;
            }
            let (spec, base) = self.specifiers()?;
            align = align.max(spec.align);
            if self.is(";") && base.record().is_some() {
                fields.push(Field { name: None, ty: base.clone(), off: 0, bits: None });
            }
            while !self.is(";") {
                let at = self.i;
                let (name, mut t) = if self.is(":") { (None, base.clone()) } else { self.declarator(base.clone())? };
                let mut bits = None;
                if self.eat(":") {
                    let w = self.constant()?;
                    if !t.is_int() || w < 0 || w as u64 > t.size().unwrap_or(0) * 8 {
                        return self.err_at(at, "bad bit-field");
                    }
                    bits = Some((0, w as u32));
                } else if let K::Array(e, None) = &*t.k {
                    // Flexible array member: takes no space.
                    t = ty(K::Array(e.clone(), Some(0)));
                }
                self.attributes()?;
                if t.size().is_none() {
                    return self.err_at(at, format!("member `{}' has an incomplete type", name.as_deref().unwrap_or("")));
                }
                if name.is_some() && fields.iter().any(|f| f.name == name) {
                    return self.err_at(at, format!("two members named `{}'", name.unwrap()));
                }
                fields.push(Field { name, ty: t, off: 0, bits });
                if !self.eat(",") {
                    break;
                }
            }
            self.want(";")?;
        }
        packed |= self.attributes()?;
        *r.body.borrow_mut() = Some(layout(union, fields, packed, align));
        Ok(t)
    }

    fn enumeration(&mut self) -> Res<Ty> {
        self.i += 1;
        self.attributes()?;
        let tag = self.ident();
        if !self.is("{") {
            return match self.tagged(&tag, false) {
                Some(t) if t.is_int() => Ok(t),
                _ => self.err(format!("enum `{}' is not defined", tag.as_deref().unwrap_or(""))),
            };
        }
        self.i += 1;
        let (mut next, mut negative) = (0i64, false);
        while !self.eat("}") {
            let Some(name) = self.ident() else { return self.err("expected a name in enum") };
            self.attributes()?;
            if self.eat("=") {
                next = self.constant()?;
            }
            negative |= next < 0;
            self.bind(&name, Entity::Enum(next));
            next += 1;
            if !self.eat(",") && !self.is("}") {
                return self.err("expected `,' or `}' in enum");
            }
        }
        let t = int_(negative);
        if let Some(tag) = tag {
            self.scopes.last_mut().unwrap().tags.insert(tag, t.clone());
        }
        Ok(t)
    }

    fn static_assert(&mut self) -> Res<bool> {
        if !self.is("_Static_assert") {
            return Ok(false);
        }
        let at = self.i;
        self.i += 1;
        self.want("(")?;
        let v = self.constant()?;
        let msg = if self.eat(",") { self.t[self.i].text.to_string() } else { String::new() };
        while !self.is(")") && self.i < self.t.len() {
            self.i += 1;
        }
        self.want(")")?;
        self.want(";")?;
        if v == 0 { self.err_at(at, format!("static assertion failed {msg}")) } else { Ok(true) }
    }

    /// A declarator around `base`: the name, if any, and the full type.
    fn declarator(&mut self, mut base: Ty) -> Res<(Option<Rc<str>>, Ty)> {
        self.attributes()?;
        while self.eat("*") {
            base = ptr(base);
            loop {
                match self.text(0) {
                    "const" | "__const" | "__const__" => base.konst = true,
                    "volatile" | "__volatile__" | "__volatile" => base.vol = true,
                    "restrict" | "__restrict" | "__restrict__" => {}
                    "__attribute__" | "__attribute" => {
                        self.attributes()?;
                        continue;
                    }
                    _ => break,
                }
                self.i += 1;
            }
        }
        if self.is("(") && self.text(1) != ")" && !self.is_type(1) {
            // Parse what follows the parentheses first, then what is inside.
            let inner = self.i + 1;
            self.skip_parens()?;
            let t = self.suffix(base)?;
            let end = std::mem::replace(&mut self.i, inner);
            let r = self.declarator(t)?;
            self.want(")")?;
            self.i = end;
            return Ok(r);
        }
        let name = self.ident();
        let t = self.suffix(base)?;
        Ok((name, t))
    }

    fn suffix(&mut self, base: Ty) -> Res<Ty> {
        if self.is("[") && self.text(1) != "[" {
            self.i += 1;
            while matches!(self.text(0), "static" | "const" | "restrict" | "__restrict" | "volatile" | "__restrict__") {
                self.i += 1;
            }
            let at = self.i;
            let len = if self.is("]") {
                None
            } else {
                self.unevaluated += 1;
                let e = self.assign()?;
                self.unevaluated -= 1;
                match e.v {
                    Some(Val::I(n)) if e.ty.is_int() && n >= 0 => Some(n as u64),
                    Some(Val::I(_)) => return self.err_at(at, "array size is negative"),
                    // Parameters: the size does not matter. The caller rejects it elsewhere.
                    _ => Some(u64::MAX),
                }
            };
            self.want("]")?;
            let elem = self.suffix(base)?;
            if len == Some(u64::MAX) {
                return Ok(ty(K::Array(elem, len)));
            }
            if elem.size().is_none() {
                return self.err_at(at, "array of an incomplete type");
            }
            return Ok(ty(K::Array(elem, len)));
        }
        if !self.eat("(") {
            return Ok(base);
        }
        if base.func().is_some() || matches!(*base.k, K::Array(..)) {
            return self.err("functions cannot return functions or arrays");
        }
        let mut f = Func { ret: base.unqual(), params: vec![], variadic: false, proto: true };
        if self.eat(")") {
            f.proto = false;
            return Ok(ty(K::Func(f)));
        }
        if self.is("void") && self.text(1) == ")" {
            self.i += 2;
            return Ok(ty(K::Func(f)));
        }
        if self.t[self.i].kind == Kind::Ident && !self.is_type(0) {
            f.params = self.old_style()?;
            return Ok(ty(K::Func(f)));
        }
        self.scopes.push(Scope::default());
        loop {
            if self.eat("...") {
                f.variadic = true;
                break;
            }
            if !self.is_type(0) {
                return self.err("expected a parameter type");
            }
            let base = self.specifiers()?.1;
            let (name, t) = self.declarator(base)?;
            self.attributes()?;
            let t = self.as_parameter(t)?;
            if let Some(n) = &name {
                self.bind(n, Entity::Local(t.clone(), n.clone()));
            }
            f.params.push((name, t));
            if !self.eat(",") {
                break;
            }
        }
        self.scopes.pop();
        self.want(")")?;
        Ok(ty(K::Func(f)))
    }

    fn as_parameter(&mut self, t: Ty) -> Res<Ty> {
        let t = match &*t.k {
            K::Array(e, _) => ptr(e.clone()),
            K::Func(_) => ptr(t),
            _ => t,
        };
        if t.is_void() {
            return self.err("a parameter cannot be void");
        }
        Ok(t)
    }

    /// The parameters of `int f(a, b) int a; char *b; {`. Callers see them like a prototype.
    fn old_style(&mut self) -> Res<Vec<(Option<Rc<str>>, Ty)>> {
        let mut names: Vec<(Rc<str>, Option<Ty>)> = vec![];
        loop {
            if self.t[self.i].kind != Kind::Ident || self.is_type(0) {
                return self.err("expected a parameter name");
            }
            names.push((self.text(0).into(), None));
            self.i += 1;
            if !self.eat(",") {
                break;
            }
        }
        self.want(")")?;
        if !self.is("{") && !self.is_type(0) {
            return self.err("parameter names without types need a function body");
        }
        while !self.is("{") {
            let base = self.specifiers()?.1;
            loop {
                let at = self.i;
                let (name, t) = self.declarator(base.clone())?;
                let t = self.as_parameter(t)?;
                // It would arrive as a double.
                if matches!(*t.k, K::Float(4)) {
                    return self.err_at(at, "float parameters of old-style definitions are not supported");
                }
                match names.iter_mut().find(|n| Some(&n.0) == name.as_ref()) {
                    Some((_, place @ None)) => *place = Some(t),
                    Some(_) => return self.err_at(at, "this parameter is declared twice"),
                    None => return self.err_at(at, "this is not a parameter of the function"),
                }
                if !self.eat(",") {
                    break;
                }
            }
            self.want(";")?;
        }
        Ok(names.into_iter().map(|(n, t)| (Some(n), t.unwrap_or_else(|| int_(true)))).collect())
    }

    fn type_name(&mut self) -> Res<Ty> {
        let base = self.specifiers()?.1;
        let at = self.i;
        let (name, t) = self.declarator(base)?;
        if name.is_some() {
            return self.err_at(at, "unexpected name in a type");
        }
        self.no_vla(&t, at)?;
        Ok(t)
    }

    fn no_vla(&self, t: &Ty, at: usize) -> Res<()> {
        match &*t.k {
            K::Array(_, Some(u64::MAX)) => self.err_at(at, "array size is not a constant (variable-length arrays are not supported)"),
            K::Array(e, _) | K::Ptr(e) => self.no_vla(e, at),
            _ => Ok(()),
        }
    }

    /// Declare a function or a variable with static storage.
    fn declare(&mut self, name: &Rc<str>, t: &Ty, spec: &Spec, at: usize) -> Res<usize> {
        if let Some(&Entity::Global(g)) = self.scopes[0].names.get(name) {
            let old = &self.globals[g];
            if !old.ty.compat(t) {
                return self.err_at(at, format!("`{name}' was declared before as `{}'", old.ty.decl(name)));
            }
            if spec.stat && !old.is_static {
                return self.err_at(at, format!("static `{name}' was declared before without static"));
            }
            let g_mut = &mut self.globals[g];
            // The more complete type wins.
            let better = match (&*g_mut.ty.k, &*t.k) {
                (K::Array(_, None), K::Array(_, Some(_))) => true,
                (K::Func(a), K::Func(b)) => b.proto && (!a.proto || !g_mut.defined),
                _ => false,
            };
            if better {
                g_mut.ty = t.clone();
            }
            g_mut.align = g_mut.align.max(spec.align);
            return Ok(g);
        }
        if self.scopes[0].names.contains_key(name) {
            return self.err_at(at, format!("`{name}' was declared before as something else"));
        }
        self.globals.push(Global { sym: name.to_string(), ty: t.clone(), is_static: spec.stat, defined: false, tentative: false, align: spec.align, data: None });
        self.scopes[0].names.insert(name.clone(), Entity::Global(self.globals.len() - 1));
        Ok(self.globals.len() - 1)
    }

    fn external(&mut self) -> Res<()> {
        if self.static_assert()? || self.t[self.i].kind == Kind::Punct && self.eat("#") {
            return Ok(());
        }
        let (spec, base) = self.specifiers()?;
        if self.eat(";") {
            return Ok(());
        }
        loop {
            let at = self.i;
            let (name, t) = self.declarator(base.clone())?;
            let Some(name) = name else { return self.err_at(at, "expected a name in this declaration") };
            self.no_vla(&t, at)?;
            self.attributes()?;
            if spec.typedef {
                self.bind(&name, Entity::Typedef(t));
            } else if t.func().is_some() {
                let g = self.declare(&name, &t, &spec, at)?;
                if self.is("{") {
                    if self.globals[g].defined {
                        return self.err_at(at, format!("`{name}' is defined twice"));
                    }
                    // Plain `inline` functions are private to the file here.
                    self.globals[g].is_static |= spec.inline && !spec.ext;
                    self.globals[g].defined = true;
                    self.globals[g].ty = t.clone();
                    return self.function(g, &t, at);
                }
            } else {
                if t.is_void() {
                    return self.err_at(at, format!("variable `{name}' cannot be void"));
                }
                let g = self.declare(&name, &t, &spec, at)?;
                if self.eat("=") {
                    if self.globals[g].defined {
                        return self.err_at(at, format!("`{name}' is defined twice"));
                    }
                    self.define_data(g, &t)?;
                } else if !spec.ext {
                    self.globals[g].tentative = true;
                }
            }
            if !self.eat(",") {
                break;
            }
        }
        self.want(";")
    }

    fn define_data(&mut self, g: usize, t: &Ty) -> Res<()> {
        let mut d = Data::default();
        // Uses inside belong to the data, not to the function around a static local.
        let body = self.body.take();
        let r = self.initializer(t, Some(&mut d), None);
        self.body = body;
        let t = r?;
        d.bytes.resize(t.size().unwrap_or(0) as usize, 0);
        self.globals[g].ty = t;
        self.globals[g].data = Some(d);
        self.globals[g].defined = true;
        Ok(())
    }

    fn function(&mut self, g: usize, t: &Ty, at: usize) -> Res<()> {
        let f = t.func().unwrap();
        self.body = Some(Body { ret: Some(f.ret.clone()), ..Default::default() });
        self.scopes.push(Scope::default());
        let mut sig = Func { ret: f.ret.clone(), params: vec![], variadic: f.variadic, proto: f.proto };
        for (i, (name, t)) in f.params.iter().enumerate() {
            let Some(name) = name else { return self.err_at(at, "a parameter has no name") };
            self.complete(t, at)?;
            self.usable(t, at)?;
            self.by_value(t);
            let low = self.name(usize::MAX - i, name);
            self.bind(name, Entity::Local(t.clone(), low.clone()));
            sig.params.push((Some(low), t.clone()));
        }
        self.by_value(&f.ret);
        if !f.ret.is_void() {
            self.complete(&f.ret, at)?;
            self.usable(&f.ret, at)?;
        }
        self.i += 1;
        self.block(|p| {
            while !p.eat("}") {
                p.statement()?;
            }
            Ok(())
        })?;
        self.scopes.pop();
        let mut body = self.body.take().unwrap();
        body.c_text = low::pick(&body.text, false);
        body.text = low::pick(&body.text, true);
        if let Some((l, at)) = body.gotos.iter().find(|(l, _)| !body.labels.contains(l)) {
            return self.err_at(*at, format!("no label `{l}' in this function"));
        }
        self.funcs.push(Func2 { global: g, sig, body });
        Ok(())
    }

    /// The type of an object must be complete and something the assembler can handle.
    fn complete(&mut self, t: &Ty, at: usize) -> Res<()> {
        self.no_vla(t, at)?;
        if t.size().is_none() {
            return self.err_at(at, format!("`{}' is an incomplete type", t.decl("")));
        }
        Ok(())
    }

    // ----- statements

    fn local_declaration(&mut self) -> Res<()> {
        let (spec, base) = self.specifiers()?;
        if self.eat(";") {
            return Ok(());
        }
        loop {
            let at = self.i;
            let (name, t) = self.declarator(base.clone())?;
            let Some(name) = name else { return self.err_at(at, "expected a name in this declaration") };
            self.attributes()?;
            if self.scopes.last().unwrap().names.contains_key(&name) && !spec.ext && t.func().is_none() {
                return self.err_at(at, format!("`{name}' is declared twice"));
            }
            if spec.typedef {
                self.no_vla(&t, at)?;
                self.bind(&name, Entity::Typedef(t));
            } else if spec.ext || t.func().is_some() {
                let g = self.declare(&name, &t, &spec, at)?;
                self.bind(&name, Entity::Global(g));
            } else if spec.stat {
                self.no_vla(&t, at)?;
                let n = self.globals.len();
                let sym = format!("{name}.{n}");
                self.globals.push(Global { sym, ty: t.clone(), is_static: true, defined: false, tentative: true, align: spec.align, data: None });
                self.bind(&name, Entity::Global(n));
                if self.eat("=") {
                    self.define_data(n, &t)?;
                }
                let t = self.globals[n].ty.clone();
                self.complete(&t, at)?;
            } else {
                self.no_vla(&t, at)?;
                let low = self.name(at, &name);
                self.bind(&name, Entity::Local(t.clone(), low.clone()));
                let mut t = t;
                if self.eat("=") {
                    t = self.initializer(&t, None, Some(Addr::variable(&low, &t)))?;
                    for (s, _) in std::mem::take(&mut self.init.code) {
                        self.emit(&format!("{s};"));
                    }
                    self.bind(&name, Entity::Local(t.clone(), low.clone()));
                }
                self.complete(&t, at)?;
                self.local(at, low.to_string(), &t, spec.align)?;
            }
            if !self.eat(",") {
                break;
            }
        }
        self.want(";")
    }

    fn local(&mut self, at: usize, name: String, t: &Ty, align: u64) -> Res<()> {
        let align = align.max(t.align());
        if align > 16 {
            return self.err_at(at, "local variables cannot be aligned to more than 16 bytes");
        }
        if let Some(b) = self.recording().filter(|b| !b.locals.iter().any(|l| l.0 == at)) {
            b.locals.push((at, name, t.clone(), align));
        }
        Ok(())
    }

    fn scoped(&mut self, f: impl FnOnce(&mut Self) -> Res<()>) -> Res<()> {
        self.scopes.push(Scope::default());
        f(self)?;
        self.scopes.pop();
        Ok(())
    }

    fn condition(&mut self) -> Res<String> {
        self.want("(")?;
        let at = self.i;
        let e = self.expr()?;
        self.scalar(&e, at)?;
        self.want(")")?;
        Ok(self.value(e).text().0)
    }

    fn looped(&mut self) -> Res<()> {
        self.body.as_mut().unwrap().loops += 1;
        self.statement()?;
        self.body.as_mut().unwrap().loops -= 1;
        Ok(())
    }

    fn statement(&mut self) -> Res<()> {
        let at = self.i;
        if at >= self.t.len() {
            return self.err("the file ends inside a function");
        }
        if self.static_assert()? {
            return Ok(());
        }
        if self.t[at].kind == Kind::Ident && self.text(1) == ":" && !listed(KEYWORDS, self.text(0)) {
            let l = self.ident().unwrap();
            self.i += 1;
            self.attributes()?;
            if !self.body.as_mut().unwrap().labels.insert(l.clone()) {
                return self.err_at(at, format!("label `{l}' is defined twice"));
            }
            self.emit_label(&format!("{l}:"));
            return if self.is("}") { Ok(()) } else { self.statement() };
        }
        if self.is_type(0) {
            return self.local_declaration();
        }
        let word = self.text(0).to_string();
        self.i += 1;
        let body = self.body.as_mut().unwrap();
        match word.as_str() {
            "{" => self.scoped(|p| {
                while !p.eat("}") {
                    p.statement()?;
                }
                Ok(())
            }),
            ";" => Ok(()),
            "if" => {
                let c = if self.body.as_ref().unwrap().prefix.is_empty() { self.condition()? } else { self.maybe(|p| p.condition())? };
                self.emit(&format!("if ({c}) {{"));
                self.block(|p| p.statement())?;
                if !self.eat("else") {
                    self.emit("}");
                } else if self.is("if") {
                    self.body.as_mut().unwrap().prefix = "} else ".into();
                    return self.scoped(|p| p.statement());
                } else {
                    self.emit("} else {");
                    self.block(|p| p.statement())?;
                    self.emit("}");
                }
                Ok(())
            }
            "while" => {
                let c = self.maybe(|p| p.condition())?;
                self.emit(&format!("while ({c}) {{"));
                self.block(|p| p.looped())?;
                self.emit("}");
                Ok(())
            }
            "do" => {
                self.emit("do {");
                self.block(|p| p.looped())?;
                if !self.eat("while") {
                    return self.err("expected `while' after the body of `do'");
                }
                let c = self.maybe(|p| p.condition())?;
                self.emit(&format!("}} while ({c});"));
                self.want(";")
            }
            "for" => self.scoped(|p| {
                p.want("(")?;
                let mut head = String::new();
                if p.is_type(0) {
                    let s = p.captured(0, |p| p.local_declaration())?;
                    head = s.trim_end().trim_end_matches(';').replace(";\n", ", ");
                } else if !p.eat(";") {
                    let e = p.expr()?;
                    head = p.effect(&e);
                    p.want(";")?;
                }
                head += ";";
                if !p.is(";") {
                    let at = p.i;
                    let e = p.maybe(|p| p.expr())?;
                    p.scalar(&e, at)?;
                    head += &format!(" {}", p.value(e).text().0);
                }
                p.want(";")?;
                head += ";";
                if !p.is(")") {
                    let e = p.maybe(|p| p.expr())?;
                    head += &format!(" {}", p.effect(&e));
                }
                p.want(")")?;
                p.emit(&format!("for ({head}) {{"));
                p.block(|p| p.looped())?;
                p.emit("}");
                Ok(())
            }),
            "switch" => {
                self.want("(")?;
                let e = self.expr()?;
                if !e.ty.is_int() {
                    return self.err_at(at, "switch needs an integer");
                }
                self.want(")")?;
                self.body.as_mut().unwrap().switches += 1;
                let c = self.value(e).text().0;
                self.emit(&format!("switch ({c}) {{"));
                self.block(|p| p.statement())?;
                self.emit("}");
                self.body.as_mut().unwrap().switches -= 1;
                Ok(())
            }
            "case" | "default" => {
                if body.switches == 0 {
                    return self.err_at(at, format!("`{word}' outside of a switch"));
                }
                let mut label = word.clone();
                if word == "case" {
                    label += &format!(" {}", self.case_label()?);
                    if self.eat("...") {
                        label += &format!(" ... {}", self.case_label()?);
                    }
                }
                self.want(":")?;
                self.emit_label(&format!("{label}:"));
                if self.is("}") { Ok(()) } else { self.statement() }
            }
            "break" | "continue" => {
                if body.loops == 0 && (word == "continue" || body.switches == 0) {
                    return self.err_at(at, format!("`{word}' outside of a loop"));
                }
                self.emit(&format!("{word};"));
                self.want(";")
            }
            "goto" => {
                let Some(l) = self.ident() else { return self.err("expected a label after goto") };
                self.emit(&format!("goto {l};"));
                self.body.as_mut().unwrap().gotos.push((l, at));
                self.want(";")
            }
            "return" => {
                let ret = body.ret.clone().unwrap();
                if self.eat(";") {
                    if !ret.is_void() {
                        self.warn(at, "return without a value in a function that returns one");
                    }
                    self.emit("return;");
                    return Ok(());
                }
                let e = self.expr()?;
                if ret.is_void() {
                    if !e.ty.is_void() {
                        return self.err_at(at, "return with a value in a void function");
                    }
                    self.emit_effect(&e);
                    self.emit("return;");
                } else {
                    self.assignable(&ret, &e, at, "return value")?;
                    if ret.record().is_none() {
                        let v = self.to(&e, &ret).0;
                        self.emit(&format!("return {v};"));
                        return self.want(";");
                    }
                    let mut e = self.settle(e);
                    if e.text().1 < low::ADD {
                        let t = self.temporary(at, "tmp", &ptr(void()))?;
                        self.emit(&format!("{t} = {};", low::paren(&e.text(), low::ASSIGN)));
                        e = e.low((t.to_string(), low::POST));
                    }
                    let (c, name) = (format!("return {};", whole(&ret, &e.text())), low::passed(&ret));
                    let model = match result_regs(&ret) {
                        _ if !low::pure(&e.text().0) => c.clone(),
                        Some(regs) => {
                            let loads: Vec<String> = parts(&ret, &e.place(), &regs).into_iter().map(|(m, r)| format!("{r} = {m}")).collect();
                            format!("{}; return;/*{name}*/", loads.join(", "))
                        }
                        None => format!("__copy(__result, {}, {})/*{name}*/; return;", low::paren(&e.text(), low::ASSIGN), ret.size().unwrap_or(0)),
                    };
                    self.emit(&low::both(&c, &model));
                }
                self.want(";")
            }
            "asm" | "__asm__" | "__asm" => self.err_at(at, "inline assembly is not supported"),
            "else" => self.err_at(at, "`else' without `if'"),
            _ => {
                self.i = at;
                let e = self.expr()?;
                self.emit_effect(&e);
                self.want(";")
            }
        }
    }

    // ----- expressions

    fn constant(&mut self) -> Res<i64> {
        self.unevaluated += 1;
        let v = self.case_label()?;
        self.unevaluated -= 1;
        Ok(v)
    }

    /// A constant that the model has to know as well.
    fn case_label(&mut self) -> Res<i64> {
        let at = self.i;
        let e = self.ternary()?;
        match e.v {
            Some(Val::I(v)) if e.ty.is_int() => Ok(v),
            _ => self.err_at(at, "expected an integer constant"),
        }
    }

    /// Arrays and functions become pointers, lvalues become values.
    fn value(&mut self, e: Ex) -> Ex {
        let v = match e.at.clone() {
            Some((Some(s), o)) => Some(Val::A(s, o)),
            Some((None, o)) => Some(Val::I(o)),
            None => None,
        };
        let place = e.place();
        match &*e.ty.k {
            K::Array(t, _) => rvalue(ptr(t.clone()), v).addr(place),
            K::Func(_) => rvalue(ptr(e.ty.clone()), v).addr(place),
            _ if e.lval && e.bits.is_some() => rvalue(Self::promote(&e), None).low(Self::read_bits(&e, &place)),
            _ if e.lval && e.ty.is_scalar() => rvalue(e.ty.unqual(), None).low(place.object(&low::scalar(&e.ty).unwrap())),
            _ => Ex { ty: e.ty.unqual(), lval: false, v: if e.lval { None } else { e.v }, ..e },
        }
    }

    fn scalar(&mut self, e: &Ex, at: usize) -> Res<()> {
        let e = self.value(e.clone());
        if e.ty.is_scalar() { Ok(()) } else { self.err_at(at, format!("`{}' cannot be used as a condition", e.ty.decl(""))) }
    }

    fn promote(e: &Ex) -> Ty {
        match &*e.ty.k {
            K::Bool => int_(true),
            K::Int { size, signed, .. } if *size < 4 || e.bits.is_some_and(|b| b < 32 || *signed && b == 32) => int_(true),
            _ => e.ty.unqual(),
        }
    }

    fn arith(a: &Ex, b: &Ex) -> Ty {
        if a.ty.is_float() || b.ty.is_float() {
            let f = |e: &Ex| if e.ty.is_float() { e.ty.size().unwrap_or(4) } else { 0 };
            return float(f(a).max(f(b)) as u8);
        }
        let (a, b) = (Self::promote(a), Self::promote(b));
        let rank = |t: &Ty| if let K::Int { rank, .. } = *t.k { rank } else { 0 };
        let (hi, lo) = if rank(&a) >= rank(&b) { (a, b) } else { (b, a) };
        if hi.is_signed() == lo.is_signed() || !hi.is_signed() || hi.size() > lo.size() {
            // Same rank and different signedness: unsigned wins.
            return hi;
        }
        match rank(&hi) {
            3 => int_(false),
            4 => long(false),
            _ => llong(false),
        }
    }

    fn is_null(e: &Ex) -> bool {
        matches!(e.v, Some(Val::I(0))) && (e.ty.is_int() || e.ty.pointee().is_some_and(|t| t.is_void()))
    }

    /// Can `e` be assigned to an object of type `to`?
    fn assignable(&mut self, to: &Ty, e: &Ex, at: usize, what: &str) -> Res<()> {
        let e = self.value(e.clone());
        let from = &e.ty;
        let bad = || self.err_at(at, format!("{what}: cannot convert `{}' to `{}'", from.decl(""), to.decl("")));
        if to.is_arith() && from.is_arith() || matches!(*to.k, K::Bool) && from.is_scalar() {
            return Ok(());
        }
        if let (Some(a), Some(b)) = (to.record(), from.record()) {
            return if Rc::ptr_eq(a, b) { Ok(()) } else { bad() };
        }
        let Some(p) = to.pointee() else { return bad() };
        if Self::is_null(&e) {
            return Ok(());
        }
        let Some(q) = from.pointee() else { return bad() };
        let bytes = |t: &Ty| matches!(*t.k, K::Int { size: 1, .. });
        if !(p.is_void() || q.is_void() || p.compat(q) || bytes(p) && bytes(q)) {
            self.warn(at, format!("{what}: `{}' becomes `{}' without a cast", from.decl(""), to.decl("")));
        } else if q.konst && !p.konst {
            self.warn(at, format!("{what}: `{}' loses its const", from.decl("")));
        }
        Ok(())
    }

    fn expr(&mut self) -> Res<Ex> {
        let mut e = self.assign()?;
        while self.eat(",") {
            let first = self.effect(&e);
            let r = self.maybe(|p| p.assign())?;
            let r = self.value(r);
            let (value, effect) = (low::paren(&r.text(), low::ASSIGN), self.effect(&r));
            e = rvalue(r.ty, None).low((format!("{first}, {value}"), low::COMMA));
            e.effect = Some(if low::pure(&effect) { first } else { format!("{first}, {effect}") });
        }
        Ok(e)
    }

    fn assign(&mut self) -> Res<Ex> {
        let at = self.i;
        let l = self.ternary()?;
        let op = self.text(0).to_string();
        if !matches!(op.as_str(), "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "&=" | "|=" | "^=" | "<<=" | ">>=") {
            return Ok(l);
        }
        self.modifiable(&l, at)?;
        self.i += 1;
        let r = self.assign()?;
        let place = l.place();
        let new = if op == "=" {
            self.assignable(&l.ty, &r, at, "assignment")?;
            r.clone()
        } else {
            let left = Ex { v: None, at: None, ..self.value(l.clone()) };
            let r = self.binary_result(&op[..op.len() - 1], left, r.clone(), at)?;
            self.assignable(&l.ty, &r, at, "assignment")?;
            r
        };
        let result = rvalue(l.ty.unqual(), None);
        if l.bits.is_some() {
            let (code, value) = self.write_bits(&l, &new, at)?;
            let e = rvalue(Self::promote(&l), None).low((format!("{code}, {}", value.0), low::COMMA));
            return Ok(Ex { effect: Some(code), ..e });
        }
        let Some(t) = low::scalar(&l.ty) else {
            let mut v = self.value(new);
            // A result in memory may not go straight to where the arguments could be.
            if classes(&l.ty).is_none() {
                v = Ex { call: None, ..self.settle(v) };
            }
            let effect = self.copy(&place, &v);
            let text = self.copy(&place, &Ex { call: None, ..v });
            return Ok(Ex { effect: Some(effect), ..result.low((text, low::POST)) });
        };
        let lv = place.object(&t).0;
        if let (Some(p), true) = (l.ty.pointee(), op != "=") {
            let r = self.value(r);
            let size = p.size().unwrap_or(1);
            let text = match r.v {
                _ if size == 1 => low::paren(&r.text(), low::ASSIGN),
                Some(Val::I(n)) => (n * size as i64).to_string(),
                _ => format!("{} * {size}", low::paren(&self.to(&r, &long(true)), low::MUL)),
            };
            return Ok(result.low((format!("{lv} {op} {text}"), low::ASSIGN)));
        }
        if op != "=" {
            // Short only where that hides nothing: no conversion, no unsigned division.
            let r = self.value(r);
            let shift = op.contains("<<") || op.contains(">>");
            let sizes = l.ty.size() >= new.ty.size() && l.ty.size() >= Some(4);
            let same = if new.ty.is_float() { l.ty.is_float() && l.ty.size() == new.ty.size() } else { l.ty.is_int() && r.ty.is_int() && sizes };
            if same && (new.ty.is_signed() || new.ty.is_float() || !matches!(op.as_str(), "/=" | "%=" | ">>=")) || !low::pure(&lv) {
                let text = if same && !shift { self.to(&r, &new.ty) } else { r.text() };
                return Ok(result.low((format!("{lv} {op} {}", low::paren(&text, low::ASSIGN)), low::ASSIGN)));
            }
        }
        let text = self.to(&new, &l.ty);
        Ok(result.low((format!("{lv} = {}", low::paren(&text, low::ASSIGN)), low::ASSIGN)))
    }

    fn modifiable(&self, e: &Ex, at: usize) -> Res<()> {
        if !e.lval || matches!(*e.ty.k, K::Array(..) | K::Func(_)) {
            return self.err_at(at, "this cannot be assigned to");
        }
        if e.ty.konst {
            return self.err_at(at, "this is const and cannot be changed");
        }
        Ok(())
    }

    fn ternary(&mut self) -> Res<Ex> {
        let at = self.i;
        self.ternary_parts(at)
    }

    fn ternary_parts(&mut self, at: usize) -> Res<Ex> {
        let c = self.binary(0)?;
        if !self.eat("?") {
            return Ok(c);
        }
        self.scalar(&c, at)?;
        let c = self.value(c);
        // A branch that a constant rules out is never compiled.
        let taken = match c.v {
            Some(Val::I(i)) => Some(i != 0),
            _ => None,
        };
        let (dead_a, dead_b) = ((taken == Some(false)) as u32, (taken == Some(true)) as u32);
        self.unevaluated += dead_a;
        let short = self.is(":");
        let a = if short { c.clone() } else { self.maybe(|p| p.expr())? };
        let a = self.value(a);
        self.unevaluated -= dead_a;
        self.want(":")?;
        self.unevaluated += dead_b;
        let b = self.maybe(|p| p.ternary())?;
        self.unevaluated -= dead_b;
        let b = self.value(b);
        let t = match (a.ty.pointee(), b.ty.pointee()) {
            _ if a.ty.is_arith() && b.ty.is_arith() => Self::arith(&a, &b),
            _ if a.ty.is_void() || b.ty.is_void() => void(),
            _ if a.ty.record().is_some() && a.ty.compat(&b.ty) => a.ty.clone(),
            (Some(_), _) if Self::is_null(&b) => a.ty.clone(),
            (_, Some(_)) if Self::is_null(&a) => b.ty.clone(),
            (Some(p), Some(q)) => {
                if !p.is_void() && !q.is_void() && !p.compat(q) {
                    self.warn(at, "the branches of ?: are pointers to different types");
                }
                if q.is_void() { b.ty.clone() } else { a.ty.clone() }
            }
            _ => return self.err_at(at, format!("the branches of ?: do not fit together: `{}' and `{}'", a.ty.decl(""), b.ty.decl(""))),
        };
        let v = match c.v {
            Some(Val::I(0)) => convert(b.v.clone(), &b.ty, &t),
            Some(Val::F(f)) if f == 0.0 => convert(b.v.clone(), &b.ty, &t),
            Some(_) => convert(a.v.clone(), &a.ty, &t),
            None => None,
        };
        let mut side = |e: &Ex| match t.pointee() {
            Some(_) => Self::untyped(e),
            None => self.to(e, &t),
        };
        let (x, y) = (side(&a), side(&b));
        let choice = |x: &Text, y: &Text| format!("{} ? {} : {}", low::paren(&c.text(), low::BINARY), x.0, low::paren(y, low::COND));
        let text = match taken {
            Some(true) => x,
            Some(false) => y,
            None if short => (format!("{} ?: {}", low::paren(&c.text(), low::BINARY), low::paren(&y, low::COND)), low::COND),
            None => (choice(&x, &y), low::COND),
        };
        Ok(rvalue(t, v).low(text))
    }

    fn binary(&mut self, min: usize) -> Res<Ex> {
        let mut l = self.cast()?;
        loop {
            let at = self.i;
            let op = self.text(0).to_string();
            let Some(prec) = LEVELS.iter().position(|o| o.contains(&op.as_str())).filter(|&p| p >= min) else { return Ok(l) };
            self.i += 1;
            let r = if prec < 2 { self.maybe(|p| p.binary(prec + 1))? } else { self.binary(prec + 1)? };
            l = self.binary_result(&op, l, r, at)?;
        }
    }

    fn binary_result(&mut self, op: &str, l: Ex, r: Ex, at: usize) -> Res<Ex> {
        let (l, r) = (self.value(l), self.value(r));
        let bad = |p: &Self| p.err_at(at, format!("`{op}' cannot combine `{}' and `{}'", l.ty.decl(""), r.ty.decl("")));
        let level = LEVELS.iter().position(|o| o.contains(&op)).unwrap() as u8;
        let plain = low::binary(op, level, &l.text(), &r.text());
        let truth = |v: Option<bool>, text: Text| Ok(rvalue(int_(true), v.map(|b| Val::I(b as i64))).low(text));
        if op == "&&" || op == "||" {
            if !l.ty.is_scalar() || !r.ty.is_scalar() {
                return bad(self);
            }
            let known = |e: &Ex| match e.v {
                Some(Val::I(i)) => Some(i != 0),
                Some(Val::F(f)) => Some(f != 0.0),
                Some(Val::L(_)) => Some(true),
                Some(Val::A(..)) => Some(true),
                None => None,
            };
            return truth(match (op, known(&l), known(&r)) {
                ("&&", Some(false), _) => Some(false),
                ("||", Some(true), _) => Some(true),
                (_, Some(_), b) => b,
                _ => None,
            }, plain);
        }
        let compare = matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=");
        let (lp, rp) = (l.ty.pointee().cloned(), r.ty.pointee().cloned());
        if lp.is_some() || rp.is_some() {
            if compare {
                match (&lp, &rp) {
                    (Some(a), Some(b)) => {
                        if !a.compat(b) && !a.is_void() && !b.is_void() {
                            self.warn(at, "comparing pointers to different types");
                        }
                    }
                    _ if Self::is_null(&l) || Self::is_null(&r) => {}
                    _ => return bad(self),
                }
                return truth(None, plain);
            }
            // Pointer arithmetic; void counts as one byte, as in GNU C.
            let step = |t: &Ty| if t.is_void() || t.func().is_some() { Some(1) } else { t.size() };
            let (p, n, pt) = match (&lp, &rp, op) {
                (Some(a), Some(b), "-") if a.compat(b) => {
                    let (Some(size), v) = (step(a), (&l.v, &r.v)) else { return bad(self) };
                    let v = match v {
                        (Some(Val::A(s, x)), Some(Val::A(t, y))) if s == t && size > 0 => Some(Val::I((x - y) / size as i64)),
                        (Some(Val::I(x)), Some(Val::I(y))) if size > 0 => Some(Val::I((x - y) / size as i64)),
                        _ => None,
                    };
                    let text = low::binary("-", 8, &Self::untyped(&l), &Self::untyped(&r));
                    let text = if size > 1 { low::binary("/", 9, &text, &(size.to_string(), low::POST)) } else { text };
                    return Ok(rvalue(long(true), v).low(text));
                }
                (Some(t), None, "+" | "-") if r.ty.is_int() => (&l, &r, t),
                (None, Some(t), "+") if l.ty.is_int() => (&r, &l, t),
                _ => return bad(self),
            };
            let Some(size) = step(pt) else { return self.err_at(at, "arithmetic on a pointer to an incomplete type") };
            let mut to = p.place();
            let sign = if op == "-" { -1 } else { 1 };
            match n.v {
                Some(Val::I(n)) => to.off += n.wrapping_mul(size as i64) * sign,
                _ => to.terms.push((n.text(), n.ty.size() == Some(8), size as i64 * sign)),
            }
            let v = match (&p.v, &n.v) {
                (Some(v), Some(Val::I(n))) => {
                    let d = n.wrapping_mul(size as i64).wrapping_mul(if op == "-" { -1 } else { 1 });
                    match v {
                        Val::A(s, o) => Some(Val::A(s.clone(), o + d)),
                        Val::I(i) => Some(Val::I(i.wrapping_add(d))),
                        _ => None,
                    }
                }
                _ => None,
            };
            let e = rvalue(p.ty.clone(), v);
            return Ok(if matches!(e.v, Some(Val::I(_))) { e } else { e.addr(to) });
        }
        if !l.ty.is_arith() || !r.ty.is_arith() {
            return bad(self);
        }
        let shift = op == "<<" || op == ">>";
        let t = if shift { Self::promote(&l) } else { Self::arith(&l, &r) };
        if t.is_float() && matches!(op, "%" | "&" | "|" | "^" | "<<" | ">>") || shift && !r.ty.is_int() {
            return bad(self);
        }
        self.usable(&t, at)?;
        let rt = if shift { r.ty.clone() } else { t.clone() };
        let (mut x, y) = (self.to(&l, &t), if shift { r.text() } else { self.to(&r, &t) });
        // The signedness decides which instruction this is.
        if t.is_int() && !t.is_signed() && matches!(op, "/" | "%" | ">>" | "<" | ">" | "<=" | ">=") && l.v.is_none() && !x.0.starts_with("(unsigned") && (shift || r.v.is_none()) {
            x = (format!("({}){}", low::scalar(&t).unwrap(), low::paren(&x, low::UNARY)), low::UNARY);
        }
        let text = low::binary(op, level, &x, &y);
        let (a, b) = (convert(l.v, &l.ty, &t), convert(r.v, &r.ty, &rt));
        let unsigned = !t.is_signed();
        let v = match (a, b) {
            (Some(Val::F(a)), Some(Val::F(b))) => {
                if compare {
                    return truth(Some(match op {
                        "==" => a == b,
                        "!=" => a != b,
                        "<" => a < b,
                        ">" => a > b,
                        "<=" => a <= b,
                        _ => a >= b,
                    }), text);
                }
                // It would have to be rounded like a long double.
                if t.size() == Some(16) {
                    return Ok(rvalue(t, None).low(text));
                }
                let v = match op {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    _ => a / b,
                };
                convert(Some(Val::F(v)), &t, &t)
            }
            (Some(a @ (Val::F(_) | Val::L(_))), Some(b @ (Val::F(_) | Val::L(_)))) if compare => {
                let wide = |v| match v {
                    Val::L(x) => x,
                    Val::F(f) => F80::double(f),
                    _ => unreachable!(),
                };
                let (a, b) = (wide(a), wide(b));
                let o = a.order(b);
                return truth(Some(match op {
                    "==" => o == Some(Ordering::Equal),
                    "!=" => o != Some(Ordering::Equal),
                    "<" => o == Some(Ordering::Less),
                    ">" => o == Some(Ordering::Greater),
                    "<=" => matches!(o, Some(Ordering::Less | Ordering::Equal)),
                    _ => matches!(o, Some(Ordering::Greater | Ordering::Equal)),
                }), text);
            }
            (Some(Val::I(a)), Some(Val::I(b))) => {
                if compare {
                    let o = if unsigned { (a as u64).cmp(&(b as u64)) } else { a.cmp(&b) };
                    return truth(Some(match op {
                        "==" => o.is_eq(),
                        "!=" => o.is_ne(),
                        "<" => o.is_lt(),
                        ">" => o.is_gt(),
                        "<=" => o.is_le(),
                        _ => o.is_ge(),
                    }), text);
                }
                let v = match op {
                    "+" => Some(a.wrapping_add(b)),
                    "-" => Some(a.wrapping_sub(b)),
                    "*" => Some(a.wrapping_mul(b)),
                    "/" | "%" if b == 0 => {
                        self.warn(at, "division by zero");
                        None
                    }
                    "/" if unsigned => Some((a as u64 / b as u64) as i64),
                    "/" => Some(a.wrapping_div(b)),
                    "%" if unsigned => Some((a as u64 % b as u64) as i64),
                    "%" => Some(a.wrapping_rem(b)),
                    "&" => Some(a & b),
                    "|" => Some(a | b),
                    "^" => Some(a ^ b),
                    _ if b < 0 || b as u64 >= t.size().unwrap_or(0) * 8 => {
                        self.warn(at, "shift by too many bits");
                        None
                    }
                    "<<" => Some(a << b),
                    _ if unsigned => Some((a as u64 >> b) as i64),
                    _ => Some(a >> b),
                };
                v.map(|v| Val::I(wrap(v, &t)))
            }
            _ => None,
        };
        if compare { truth(None, text) } else { Ok(rvalue(t, v).low(text)) }
    }

    /// Small structs with a long double travel on the x87 stack, which nobody ever needs.
    fn usable(&self, t: &Ty, at: usize) -> Res<()> {
        if self.body.is_some() && self.unevaluated == 0 && t.record().is_some() && t.size() == Some(16) && classes(t).is_none() && t.align() == 16 {
            return self.err_at(at, "passing a struct this small with a long double in it by value is not supported");
        }
        Ok(())
    }

    fn cast(&mut self) -> Res<Ex> {
        if !(self.is("(") && self.is_type(1)) {
            return self.unary();
        }
        let at = self.i;
        self.i += 1;
        let t = self.type_name()?;
        self.want(")")?;
        if self.is("{") {
            self.i = at;
            return self.unary();
        }
        let e = self.cast()?;
        let e = self.value(e);
        if t.is_void() {
            let s = self.effect(&e);
            return Ok(rvalue(void(), None).low((s, low::COMMA)));
        }
        self.usable(&t, at)?;
        let float_ptr = |a: &Ty, b: &Ty| a.is_float() && b.pointee().is_some();
        if !t.is_scalar() && !(t.record().is_some() && t.compat(&e.ty)) || !e.ty.is_scalar() && t.is_scalar() || float_ptr(&t, &e.ty) || float_ptr(&e.ty, &t) {
            return self.err_at(at, format!("cannot cast `{}' to `{}'", e.ty.decl(""), t.decl("")));
        }
        let v = convert(e.v.clone(), &e.ty, &t);
        let r = rvalue(t.unqual(), v);
        if t.record().is_some() || t.pointee().is_some() && e.ty.pointee().is_some() {
            return Ok(if matches!(r.v, Some(Val::I(_))) { r } else { r.addr(e.place()) });
        }
        let mut text = self.to(&e, &t);
        if t.is_int() && e.ty.is_int() && low::scalar(&t.unqual()) != low::scalar(&e.ty) && !matches!(*t.k, K::Bool) && !text.0.starts_with(&format!("({})", low::scalar(&t.unqual()).unwrap())) {
            text = (format!("({}){}", low::scalar(&t.unqual()).unwrap(), low::paren(&text, low::UNARY)), low::UNARY);
        }
        Ok(if t.pointee().is_some() && r.v.is_none() { r.addr(Addr::new(text)) } else { r.low(text) })
    }

    fn unary(&mut self) -> Res<Ex> {
        let at = self.i;
        let op = self.text(0).to_string();
        match op.as_str() {
            "++" | "--" => {
                self.i += 1;
                let e = self.unary()?;
                self.step(e, at, &op, false)
            }
            "&" => {
                self.i += 1;
                let e = self.cast()?;
                if e.bits.is_some() || !e.lval && e.ty.func().is_none() {
                    return self.err_at(at, "cannot take the address of this");
                }
                let place = e.place();
                let v = e.at.map(|(s, o)| s.map_or(Val::I(o), |s| Val::A(s, o)));
                let r = rvalue(ptr(e.ty), v);
                Ok(if matches!(r.v, Some(Val::I(_))) { r } else { r.addr(place) })
            }
            "*" => {
                self.i += 1;
                let e = self.cast()?;
                self.deref(e, at)
            }
            "+" | "-" | "~" | "!" => {
                self.i += 1;
                let e = self.cast()?;
                let e = self.value(e);
                if op == "!" {
                    self.scalar(&e, at)?;
                    let v = match e.v {
                        Some(Val::I(i)) => Some(Val::I((i == 0) as i64)),
                        Some(Val::F(f)) => Some(Val::I((f == 0.0) as i64)),
                        Some(Val::L(_)) => Some(Val::I(0)),
                        Some(Val::A(..)) => Some(Val::I(0)),
                        None => None,
                    };
                    return Ok(rvalue(int_(true), v).low((format!("!{}", low::paren(&e.text(), low::UNARY)), low::UNARY)));
                }
                if !e.ty.is_arith() || op == "~" && !e.ty.is_int() {
                    return self.err_at(at, format!("`{op}' cannot be applied to `{}'", e.ty.decl("")));
                }
                self.usable(&e.ty, at)?;
                let t = Self::promote(&e);
                let mut text = self.to(&e, &t);
                if op != "+" {
                    let space = if text.0.starts_with(&*op) { " " } else { "" };
                    text = (format!("{op}{space}{}", low::paren(&text, low::UNARY)), low::UNARY);
                }
                // `-2.9` is one constant for the model, or it may forget the minus.
                if t.is_float() && op == "-" && e.is_literal() && !e.text().0.starts_with('-') {
                    let negative = match &e.v {
                        Some(Val::F(f)) => Some(Val::F(-f)),
                        Some(Val::L(x)) => Some(Val::L(x.neg())),
                        _ => None,
                    };
                    if let Some(v) = negative {
                        self.known_float(&text.0, float_bytes(&v, t.size().unwrap_or(8)));
                    }
                }
                let v = match (op.as_str(), convert(e.v, &e.ty, &t)) {
                    ("-", Some(Val::I(i))) => Some(Val::I(wrap(i.wrapping_neg(), &t))),
                    ("-", Some(Val::F(f))) => Some(Val::F(-f)),
                    ("-", Some(Val::L(x))) => Some(Val::L(x.neg())),
                    ("~", Some(Val::I(i))) => Some(Val::I(wrap(!i, &t))),
                    (_, v) => v,
                };
                Ok(rvalue(t, v).low(text))
            }
            "sizeof" | "_Alignof" | "__alignof__" => {
                self.i += 1;
                self.unevaluated += 1;
                let start = self.i;
                let t = if self.is("(") && self.is_type(1) {
                    self.i += 1;
                    let t = self.type_name()?;
                    self.want(")")?;
                    if self.is("{") {
                        self.i = start;
                        self.unary()?.ty
                    } else {
                        t
                    }
                } else {
                    self.unary()?.ty
                };
                self.unevaluated -= 1;
                let n = match (op.as_str(), t.size()) {
                    ("sizeof", Some(n)) => n,
                    ("sizeof", None) => return self.err_at(at, format!("`{}' has no size", t.decl(""))),
                    _ => t.align(),
                };
                Ok(rvalue(long(false), Some(Val::I(n as i64))))
            }
            "__extension__" => {
                self.i += 1;
                self.cast()
            }
            _ => self.postfix(),
        }
    }

    fn step(&mut self, e: Ex, at: usize, op: &str, after: bool) -> Res<Ex> {
        self.modifiable(&e, at)?;
        if !e.ty.is_scalar() {
            return self.err_at(at, "++ and -- need a number or a pointer");
        }
        let place = e.place();
        let result = rvalue(e.ty.unqual(), None);
        if e.bits.is_some() {
            let old = self.value(e.clone());
            let new = self.binary_result(&op[..1], old.clone(), rvalue(int_(true), Some(Val::I(1))), at)?;
            let (code, value) = self.write_bits(&e, &new, at)?;
            let text = if after {
                // The token after a postfix operator's operand is free as a key: it is the operator.
                let t = self.temporary(usize::MAX / 2 + at, "old", &old.ty)?;
                format!("{t} = {}, {code}, {t}", old.text().0)
            } else {
                format!("{code}, {}", value.0)
            };
            return Ok(Ex { effect: Some(code), ..rvalue(Self::promote(&e), None).low((text, low::COMMA)) });
        }
        let lv = place.object(&low::scalar(&e.ty).unwrap());
        if let Some(t) = e.ty.pointee() {
            if t.size().is_none() && !t.is_void() {
                return self.err_at(at, "arithmetic on a pointer to an incomplete type");
            }
            let size = t.size().unwrap_or(1) as i64;
            // Never p++: in *p++ it is easily taken for a step of what p points to.
            let code = format!("{} {}= {size}", lv.0, &op[..1]);
            let mut to = Addr::new((code.clone(), low::ASSIGN));
            if after {
                to.off = if op == "++" { -size } else { size };
            }
            return Ok(Ex { effect: Some(code), ..result.addr(to) });
        }
        Ok(result.low(if after { (format!("{}{op}", low::paren(&lv, low::POST)), low::POST) } else { (format!("{op}{}", low::paren(&lv, low::UNARY)), low::UNARY) }))
    }

    fn deref(&mut self, e: Ex, at: usize) -> Res<Ex> {
        let e = self.value(e);
        let Some(t) = e.ty.pointee().cloned() else { return self.err_at(at, format!("`{}' is not a pointer", e.ty.decl(""))) };
        if t.is_void() {
            return self.err_at(at, "cannot dereference a void pointer");
        }
        let low = e.low.clone();
        let place = match e.v {
            Some(Val::A(s, o)) => Some((Some(s), o)),
            Some(Val::I(o)) => Some((None, o)),
            _ => None,
        };
        Ok(Ex { lval: t.func().is_none(), at: place, low, ..rvalue(t, None) })
    }

    fn member(&mut self, e: Ex, at: usize) -> Res<Ex> {
        let Some(name) = self.ident() else { return self.err("expected a member name") };
        let Some(r) = e.ty.record().cloned() else { return self.err_at(at, format!("`{}' has no members", e.ty.decl(""))) };
        if r.body.borrow().is_none() {
            return self.err_at(at, format!("`{}' is incomplete", r.name));
        }
        let e = self.settle(e);
        let Some((_, f)) = r.find(&name) else { return self.err_at(self.i - 1, format!("`{}' has no member `{name}'", r.name)) };
        let mut t = f.ty.clone();
        t.konst |= e.ty.konst;
        t.vol |= e.ty.vol;
        let mut to = e.place().plus(f.off);
        to.note += if to.note.is_empty() { "" } else { "." };
        to.note += &name;
        // Members of a returned struct are in memory too, but cannot be assigned to.
        Ok(Ex { lval: true, bits: f.bits.map(|b| b.1), shift: f.bits.map_or(0, |b| b.0), at: e.at.map(|(s, o)| (s, o + f.off as i64)), ..rvalue(t, None).addr(to) })
    }

    fn postfix(&mut self) -> Res<Ex> {
        let mut e = self.primary()?;
        loop {
            let at = self.i;
            match self.text(0) {
                "[" => {
                    self.i += 1;
                    let i = self.expr()?;
                    self.want("]")?;
                    let p = self.binary_result("+", e, i, at)?;
                    e = self.deref(p, at)?;
                }
                "(" => {
                    self.i += 1;
                    e = self.call(e, at)?;
                }
                "." => {
                    self.i += 1;
                    e = self.member(e, at)?;
                }
                "->" => {
                    self.i += 1;
                    let s = self.deref(e, at)?;
                    e = self.member(s, at)?;
                }
                "++" | "--" => {
                    let op = self.text(0).to_string();
                    self.i += 1;
                    e = self.step(e, at, &op, true)?;
                }
                _ => return Ok(e),
            }
        }
    }

    fn call(&mut self, f: Ex, at: usize) -> Res<Ex> {
        let f = self.value(f);
        let Some(t) = f.ty.pointee().filter(|t| t.func().is_some()).cloned() else { return self.err_at(at, "this is not a function") };
        let sig = t.func().unwrap();
        let direct = matches!(&f.v, Some(Val::A(s, 0)) if f.text().0 == *s);
        let callee = if direct { f.text().0 } else { format!("(({}){})", low::signature(sig, "(*)", false), low::paren(&f.text(), low::UNARY)) };
        let (mut args, mut types, mut structs): (Vec<String>, Vec<_>, Vec<(usize, Ex)>) = (vec![], vec![], vec![]);
        let (mut n, mut outgoing) = (0, 0);
        while !self.is(")") {
            let here = self.i;
            let a = self.assign()?;
            let mut a = self.value(a);
            a = self.settle(a);
            self.usable(&a.ty, here)?;
            match sig.params.get(n) {
                Some((_, p)) => {
                    self.usable(p, here)?;
                    self.assignable(p, &a, here, &format!("argument {}", n + 1))?;
                }
                None if sig.proto && !sig.variadic => return self.err_at(here, format!("too many arguments: `{}'", t.decl("f"))),
                None if a.ty.is_void() => return self.err_at(here, "a void value cannot be an argument"),
                None => {}
            }
            let wide = float(a.ty.size().unwrap_or(8).max(8) as u8);
            let text = match sig.params.get(n) {
                _ if a.ty.record().is_some() => {
                    self.by_value(&a.ty);
                    structs.push((args.len(), a.clone()));
                    whole(&a.ty, &a.text())
                }
                Some((_, p)) => low::paren(&self.to(&a, p), low::ASSIGN),
                None if a.ty.is_float() => low::paren(&self.to(&a, &wide), low::ASSIGN),
                None if a.ty.pointee().is_some() && matches!(a.v, Some(Val::I(_))) => format!("(void *){}", low::paren(&a.text(), low::UNARY)),
                None => low::paren(&a.text(), low::ASSIGN),
            };
            let passed = match sig.params.get(n) {
                Some((_, p)) => p.clone(),
                None if a.ty.is_float() => wide,
                None => a.ty.clone(),
            };
            types.push((None, passed));
            args.push(text);
            n += 1;
            // An upper bound: small structs may fit into registers.
            outgoing += match a.ty.size().unwrap_or(0).next_multiple_of(8) {
                size if a.ty.align() == 16 => size + 8,
                size if a.ty.record().is_some() => size,
                _ if n > 6 => 8,
                _ => 0,
            };
            if !self.eat(",") {
                break;
            }
        }
        self.want(")")?;
        if n < sig.params.len() {
            return self.err_at(at, format!("too few arguments: `{}'", t.decl("f")));
        }
        self.usable(&sig.ret, at)?;
        if let Some(b) = self.recording() {
            b.outgoing = b.outgoing.max(outgoing);
        }
        // Where the parts of structs go.
        let sent = Func { ret: sig.ret.clone(), params: types, variadic: false, proto: true };
        let arrivals = convention(&sent, true).1;
        if sent.params.iter().any(|p| matches!(*p.1.k, K::Float(16))) {
            for (i, a) in arrivals.iter().enumerate().filter(|(i, _)| !structs.iter().any(|s| s.0 == *i)) {
                if let Arrival::Stack(at) = a {
                    args[i] = low::both(&args[i], &format!("{{{at}(%rsp) = {}}}", args[i]));
                }
            }
        }
        for (i, e) in structs.iter().filter(|s| low::pure(&s.1.text().0)) {
            let moves = match &arrivals[*i] {
                Arrival::Regs(regs) => parts(&e.ty, &e.place(), regs).into_iter().map(|(m, r)| format!("{r} = {m}")).collect::<Vec<_>>().join(", "),
                Arrival::Stack(at) => format!("{at}(%rsp) = {} bytes at {}", e.ty.size().unwrap_or(0), e.text().0),
            };
            args[*i] = low::both(&args[*i], &format!("{{{moves}}}/*{}*/", low::passed(&e.ty)));
        }
        self.result(&sig.ret, format!("{callee}({})", args.join(", ")), at)
    }

    fn number(&mut self, s: &str, at: usize) -> Res<Ex> {
        let l = s.to_lowercase().replace('\'', "");
        let hex = l.starts_with("0x");
        if l.contains('.') || !hex && l.contains('e') || hex && l.contains('p') {
            let (body, size) = match l.strip_suffix(['f', 'l']) {
                Some(b) if !hex || l.contains('p') => (b, if l.ends_with('f') { 4 } else { 16 }),
                _ => (l.as_str(), 8),
            };
            let v = match size {
                _ if hex => hex_float(&body[2..]).map(|x| if size == 16 { long_double(x) } else { Val::F(x.to_double()) }),
                16 => F80::parse(body).map(long_double),
                4 => body.parse::<f32>().ok().map(|f| Val::F(f as f64)),
                _ => body.parse::<f64>().ok().map(Val::F),
            };
            let Some(v) = v else { return self.err_at(at, format!("bad number `{s}'")) };
            let t = float(size);
            self.known_float(s, float_bytes(&v, size as u64));
            return Ok(rvalue(t, Some(v)).low((s.to_string(), low::POST)));
        }
        let body = l.trim_end_matches(['u', 'l']);
        let suffix = &l[body.len()..];
        let (digits, radix) = match body.get(..2) {
            Some("0x") => (&body[2..], 16),
            Some("0b") => (&body[2..], 2),
            Some(_) if body.starts_with('0') => (&body[1..], 8),
            _ => (body, 10),
        };
        let Ok(v) = u64::from_str_radix(digits, radix) else { return self.err_at(at, format!("bad number `{s}'")) };
        if !matches!(suffix, "" | "u" | "l" | "ul" | "lu" | "ll" | "ull" | "llu") {
            return self.err_at(at, format!("bad number suffix in `{s}'"));
        }
        let (u, longs) = (suffix.contains('u'), suffix.matches('l').count());
        let may_unsigned = u || radix != 10;
        let t = match longs {
            0 if !u && v <= i32::MAX as u64 => int_(true),
            0 if may_unsigned && v <= u32::MAX as u64 => int_(false),
            0 | 1 if !u && v <= i64::MAX as u64 => long(true),
            0 | 1 if may_unsigned => long(false),
            2 if !u && v <= i64::MAX as u64 => llong(true),
            2 if may_unsigned => llong(false),
            _ => return self.err_at(at, format!("`{s}' is too large")),
        };
        Ok(Ex { low: Low::Text(s.to_string(), low::POST), ..rvalue(t, Some(Val::I(v as i64))) })
    }

    /// One or more adjacent string literals: spelling, bytes with terminator, element type.
    fn string(&mut self) -> Res<(String, Vec<u8>, Ty)> {
        let start = self.i;
        while self.t.get(self.i).is_some_and(|t| t.kind == Kind::Str) {
            self.i += 1;
        }
        let toks = &self.t[start..self.i];
        let width = toks.iter().map(|t| literal_width(&t.text)).max().unwrap();
        let mut bytes = vec![];
        for (c, raw) in toks.iter().flat_map(|t| unescape(&t.text)) {
            match (width, char::from_u32(c)) {
                (1, Some(ch)) if !raw => bytes.extend(ch.to_string().as_bytes()),
                (2, Some(ch)) if !raw => bytes.extend(ch.encode_utf16(&mut [0; 2]).iter().flat_map(|u| u.to_le_bytes())),
                _ => bytes.extend(&c.to_le_bytes()[..width as usize]),
            }
        }
        bytes.resize(bytes.len() + width as usize, 0);
        let t = match width {
            1 => char_(),
            2 => short(false),
            _ => int_(toks.iter().any(|t| t.text.starts_with('L'))),
        };
        Ok((one_line(toks), bytes, t))
    }

    fn string_object(&mut self, spelling: String, bytes: Vec<u8>, elem: Ty) -> Ex {
        let width = elem.size().unwrap();
        let t = ty(K::Array(elem, Some(bytes.len() as u64 / width)));
        let place = Addr::new((spelling.clone(), low::POST));
        let sym = if self.unevaluated > 0 {
            None
        } else if let Some(b) = self.body.as_mut() {
            if !b.strings.iter().any(|s| s.0 == spelling && s.1 == bytes) {
                b.strings.push((spelling, bytes, width));
            }
            None
        } else {
            Some(self.anonymous(t.clone(), Data { bytes, relocs: BTreeMap::new() }, true))
        };
        Ex { lval: true, at: sym.map(|s| (Some(s), 0)), ..rvalue(t, None).addr(place) }
    }

    /// Unnamed static data, for strings and compound literals in global initialisers.
    fn anonymous(&mut self, mut t: Ty, data: Data, konst: bool) -> String {
        t.konst = konst;
        let n = self.globals.len();
        let sym = format!(".Lanon{n}");
        self.globals.push(Global { sym: sym.clone(), ty: t, is_static: true, defined: true, tentative: false, align: 0, data: Some(data) });
        sym
    }

    fn primary(&mut self) -> Res<Ex> {
        let at = self.i;
        let Some(t) = self.t.get(at).cloned() else { return self.err("the file ends inside an expression") };
        match t.kind {
            Kind::Num => {
                self.i += 1;
                return self.number(&t.text, at);
            }
            Kind::Char => {
                self.i += 1;
                let c = unescape(&t.text);
                let w = literal_width(&t.text);
                if c.is_empty() {
                    return self.err_at(at, "empty character constant");
                }
                let v = match w {
                    1 if c.len() == 1 && (c[0].0 < 128 || c[0].1) => c[0].0 as u8 as i8 as i64,
                    1 => return self.err_at(at, "character constant with more than one byte"),
                    2 => c[0].0 as u16 as i64,
                    _ => c[0].0 as i32 as i64,
                };
                return Ok(Ex { low: Low::Text(t.text.to_string(), low::POST), ..rvalue(int_(true), Some(Val::I(v))) });
            }
            Kind::Str => {
                let (s, b, t) = self.string()?;
                return Ok(self.string_object(s, b, t));
            }
            _ => {}
        }
        match &*t.text {
            "(" if self.is_type(1) => {
                // Compound literal.
                self.i += 1;
                let t = self.type_name()?;
                self.want(")")?;
                if self.body.is_some() {
                    let name = self.name(at, "literal");
                    let t = self.initializer(&t, None, Some(Addr::variable(&name, &t)))?;
                    let code: Vec<String> = std::mem::take(&mut self.init.code).into_iter().map(|c| c.0).collect();
                    self.complete(&t, at)?;
                    self.local(at, name.to_string(), &t, 0)?;
                    let mut place = Addr::variable(&name, &t);
                    if self.maybe == 0 && self.unevaluated == 0 {
                        code.iter().for_each(|c| self.emit(&format!("{c};")));
                        return Ok(Ex { lval: true, ..rvalue(t, None).addr(place) });
                    }
                    place.base = (format!("({}, {})", code.join(", "), place.pointer().0), low::POST);
                    place.var = None;
                    return Ok(Ex { lval: true, ..rvalue(t, None).addr(place) });
                }
                let mut d = Data::default();
                let t = self.initializer(&t, Some(&mut d), None)?;
                d.bytes.resize(t.size().unwrap_or(0) as usize, 0);
                let s = self.anonymous(t.clone(), d, t.konst);
                return Ok(Ex { lval: true, at: Some((Some(s), 0)), ..rvalue(t, None) });
            }
            "(" if self.text(1) == "{" && self.body.is_some() => {
                // GNU statement expression: the value of the last statement.
                self.i += 2;
                self.scopes.push(Scope::default());
                let mut last = rvalue(void(), None);
                let body = self.body.as_mut().unwrap();
                let outer = (std::mem::take(&mut body.text), std::mem::take(&mut body.prefix));
                body.depth += 1;
                let maybe = std::mem::take(&mut self.maybe);
                while !self.eat("}") {
                    if !matches!(&last.low, Low::Text(s, _) if s.is_empty()) {
                        self.emit_effect(&last);
                    }
                    let start = self.i;
                    let statement = self.is_type(0) || listed(" { if for while do switch return goto break continue case default ; ", self.text(0)) || self.text(1) == ":";
                    if statement {
                        self.statement()?;
                        last = rvalue(void(), None);
                    } else {
                        let e = self.expr()?;
                        last = Ex { v: None, ..self.value(e) };
                        self.want(";")?;
                    }
                    debug_assert!(self.i > start);
                }
                self.scopes.pop();
                self.maybe = maybe;
                self.want(")")?;
                let value = last.text().0;
                if !value.is_empty() {
                    self.emit(&format!("{value};"));
                }
                let body = self.body.as_mut().unwrap();
                body.depth -= 1;
                let text = format!("({{\n{}{}}})", body.text, "    ".repeat(body.depth));
                (body.text, body.prefix) = outer;
                return Ok(rvalue(last.ty, None).low((text, low::POST)));
            }
            "(" => {
                self.i += 1;
                let e = self.expr()?;
                self.want(")")?;
                return Ok(e);
            }
            "_Generic" => return self.generic(),
            _ => {}
        }
        let Some(name) = self.ident() else { return self.err(format!("expected an expression before `{}'", t.text)) };
        if name.starts_with("__builtin_") {
            return self.builtin(&name, at);
        }
        match self.lookup(&name).cloned() {
            Some(Entity::Local(t, low)) => {
                let place = Addr::variable(&low, &t);
                Ok(Ex { lval: true, ..rvalue(t, None).addr(place) })
            }
            Some(Entity::Enum(v)) => {
                Ok(rvalue(int_(true), Some(Val::I(v))))
            }
            Some(Entity::Global(g)) => {
                let (t, sym) = (self.globals[g].ty.clone(), self.globals[g].sym.clone());
                if self.unevaluated == 0 {
                    match self.body.as_mut() {
                        Some(b) => drop(b.globals.insert(name.to_string(), g)),
                        None => drop(self.roots.insert(g)),
                    }
                }
                let place = Addr::variable(&sym, &t);
                Ok(Ex { lval: t.func().is_none(), at: Some((Some(sym), 0)), ..rvalue(t, None).addr(place) })
            }
            Some(Entity::Typedef(_)) => self.err_at(at, format!("`{name}' is a type, not a value")),
            None if matches!(&*name, "__func__" | "__FUNCTION__" | "__PRETTY_FUNCTION__") && self.body.is_some() => {
                let f = self.globals.iter().rev().find(|g| g.defined && g.ty.func().is_some()).map_or(String::new(), |g| g.sym.clone());
                let bytes = [f.as_bytes(), &[0]].concat();
                Ok(self.string_object(format!("\"{f}\""), bytes, char_()))
            }
            None if self.is("(") => self.err_at(at, format!("function `{name}' is not declared (missing #include?)")),
            None => self.err_at(at, format!("`{name}' is not declared")),
        }
    }

    fn builtin(&mut self, name: &str, at: usize) -> Res<Ex> {
        self.want("(")?;
        let r = match name {
            "__builtin_offsetof" => {
                let t = self.type_name()?;
                self.want(",")?;
                self.unevaluated += 1;
                let mut e = self.member(Ex { lval: true, at: Some((None, 0)), ..rvalue(t, None) }, at)?;
                while !self.is(")") {
                    if self.eat(".") {
                        e = self.member(e, at)?;
                    } else {
                        self.want("[")?;
                        let i = self.expr()?;
                        self.want("]")?;
                        let p = self.binary_result("+", e, i, at)?;
                        e = self.deref(p, at)?;
                    }
                }
                self.unevaluated -= 1;
                rvalue(long(false), e.at.map(|(_, o)| Val::I(o)))
            }
            "__builtin_va_arg" => {
                let list = self.assign()?;
                let list = self.value(list).text();
                self.want(",")?;
                let t = self.type_name()?;
                self.complete(&t, at)?;
                self.result(&t, format!("__va_arg({}, {})", low::paren(&list, low::ASSIGN), low::passed(&t)), at)?
            }
            "__builtin_va_start" | "__builtin_va_end" | "__builtin_va_copy" => {
                let mut args = vec![];
                while !self.is(")") {
                    let e = self.assign()?;
                    args.push(low::paren(&self.value(e).text(), low::ASSIGN));
                    self.eat(",");
                }
                rvalue(void(), None).low((format!("{}({})", name.replace("builtin_", ""), args.join(", ")), low::POST))
            }
            _ => return self.err_at(at, format!("`{name}' is not supported")),
        };
        self.want(")")?;
        if let Some(b) = self.recording() {
            b.varargs |= name.starts_with("__builtin_va");
        }
        Ok(r)
    }

    fn generic(&mut self) -> Res<Ex> {
        let at = self.i;
        self.i += 1;
        self.want("(")?;
        self.unevaluated += 1;
        let c = self.assign()?;
        let c = self.value(c);
        self.unevaluated -= 1;
        let mut chosen: Option<(Ex, bool)> = None;
        while self.eat(",") {
            let (hit, default) = if self.eat("default") { (false, true) } else { (self.type_name()?.compat(&c.ty), false) };
            self.want(":")?;
            let skip = !(hit || default);
            self.unevaluated += skip as u32;
            let e = self.assign()?;
            self.unevaluated -= skip as u32;
            if hit || default && chosen.is_none() {
                chosen = Some((e, default));
            }
        }
        self.want(")")?;
        chosen.map(|c| c.0).ok_or(()).or_else(|_| self.err_at(at, format!("no _Generic branch for `{}'", c.ty.decl(""))))
    }

    // ----- initialisers

    /// Parse an initialiser for `t`. With `d`, everything must be constant and is stored.
    /// Returns the type with its array length filled in.
    /// Local variables are at `to`; the code is then in `self.init.code`.
    fn initializer(&mut self, t: &Ty, mut d: Option<&mut Data>, to: Option<Addr>) -> Res<Ty> {
        let outer = std::mem::replace(&mut self.init, Init { to: to.clone(), ..Default::default() });
        let n = self.init(t, 0, &mut d)?;
        let mut init = std::mem::replace(&mut self.init, outer);
        let t = &match &*t.k {
            K::Array(e, None) => Ty { konst: t.konst, ..ty(K::Array(e.clone(), Some(n))) },
            _ => t.clone(),
        };
        if let Some(to) = to.filter(|_| init.clear || payload(t).is_none_or(|n| init.bytes < n)) {
            init.code.retain(|c| !c.1);
            init.code.insert(0, (format!("__zero({}, {})", to.pointer().0, t.size().unwrap_or(0)), true));
        }
        self.init.code = init.code;
        if t.size().is_none() {
            return self.err("this type is incomplete and cannot be initialised");
        }
        Ok(t.clone())
    }

    /// Returns the number of elements seen, for arrays.
    fn init(&mut self, t: &Ty, off: u64, d: &mut Option<&mut Data>) -> Res<u64> {
        let at = self.i;
        if let K::Array(e, len) = &*t.k {
            // A string for a character array, possibly in braces.
            let braced = self.is("{") && self.t.get(at + 1).is_some_and(|t| t.kind == Kind::Str);
            if e.is_int() && self.t.get(at + braced as usize).is_some_and(|t| t.kind == Kind::Str) {
                self.i += braced as usize;
                let (spelling, mut bytes, st) = self.string()?;
                if st.size() != e.size() {
                    return self.err_at(at, "string of the wrong character type");
                }
                let w = e.size().unwrap() as usize;
                let n = bytes.len() / w;
                if let Some(len) = *len {
                    if n as u64 > len + 1 {
                        self.warn(at, "the string is longer than the array");
                    }
                    bytes.truncate(len as usize * w);
                }
                match d {
                    Some(d) => d.put(off, &bytes),
                    None => {
                        let to = self.init.to.as_ref().map_or(String::new(), |a| a.plus(off).pointer().0);
                        self.init.bytes += bytes.len() as u64;
                        self.init.code.push((format!("__copy({to}, {spelling}, {})", bytes.len()), false));
                        self.string_object(spelling, bytes, st);
                    }
                }
                if braced {
                    self.eat(",");
                    self.want("}")?;
                }
                return Ok(n as u64);
            }
        }
        let aggregate = matches!(*t.k, K::Array(..) | K::Rec(_));
        if self.is("{") {
            self.i += 1;
            if !aggregate {
                let r = self.init(t, off, d)?;
                self.eat(",");
                self.want("}")?;
                return Ok(r);
            }
            return self.init_list(t, off, d, true);
        }
        if aggregate {
            if t.record().is_some() {
                // A whole struct value, or else the first of its members without braces.
                let warnings = self.warnings.len();
                let written = self.body.as_ref().map_or(0, |b| b.text.len());
                let e = self.assign()?;
                if t.compat(&e.ty) {
                    if d.is_some() {
                        return self.err_at(at, "initialiser is not a constant");
                    }
                    let (e, to) = (self.value(e), self.init.to.clone().unwrap().plus(off));
                    let code = self.copy(&to, &e);
                    self.init.code.push((code, false));
                    self.init.bytes += payload(t).unwrap_or(0);
                    self.init.clear |= payload(t).is_none() && off > 0;
                    if off == 0 && payload(t).is_none() {
                        self.init.bytes = u64::MAX / 2;
                    }
                    return Ok(0);
                }
                self.warnings.truncate(warnings);
                if let Some(b) = self.body.as_mut() {
                    b.text.truncate(written);
                }
                self.i = at;
            } else if off == 0 && matches!(self.text(0), "") && !matches!(self.t.get(at).map(|t| t.kind), Some(Kind::Num | Kind::Char | Kind::Str)) {
                return self.err("an array needs an initialiser in braces");
            }
            return self.init_list(t, off, d, false);
        }
        let e = self.assign()?;
        self.assignable(t, &e, at, "initialiser")?;
        if d.is_some() {
            let e = self.value(e);
            let v = convert(e.v, &e.ty, t);
            self.store(t, off, None, v, d, at)?;
        } else if let Some(to) = self.init.to.clone() {
            let text = low::paren(&self.to(&e, t), low::ASSIGN);
            let place = to.plus(off).object(&low::scalar(t).unwrap()).0;
            let zero = matches!(e.v, Some(Val::I(0))) && !e.lval;
            self.init.code.push((format!("{place} = {text}"), zero));
            self.init.bytes += t.size().unwrap_or(0);
        }
        Ok(0)
    }

    fn store(&mut self, t: &Ty, off: u64, bits: Option<(u32, u32)>, v: Option<Val>, d: &mut Option<&mut Data>, at: usize) -> Res<()> {
        let Some(d) = d else { return Ok(()) };
        let size = t.size().unwrap_or(0) as usize;
        match (v, bits) {
            (Some(Val::I(v)), Some((shift, width))) => {
                let mut unit = [0u8; 8];
                let old = d.bytes.get(off as usize..(off as usize + size).min(d.bytes.len())).unwrap_or(&[]);
                unit[..old.len()].copy_from_slice(old);
                let mask = if width == 64 { u64::MAX } else { (1 << width) - 1 } << shift;
                let new = u64::from_le_bytes(unit) & !mask | (v as u64) << shift & mask;
                d.put(off, &new.to_le_bytes()[..size]);
            }
            (Some(Val::I(v)), None) => d.put(off, &v.to_le_bytes()[..size]),
            (Some(v @ (Val::F(_) | Val::L(_))), None) => d.put(off, &float_bytes(&v, size as u64)),
            (Some(Val::A(s, o)), None) => {
                d.put(off, &[0; 8]);
                d.relocs.insert(off, (s, o));
            }
            _ => return self.err_at(at, "initialiser is not a constant"),
        }
        Ok(())
    }

    /// The members of an aggregate. Without braces, stop when it is full and
    /// leave the rest to the aggregate around it.
    fn init_list(&mut self, t: &Ty, off: u64, d: &mut Option<&mut Data>, braced: bool) -> Res<u64> {
        let (mut next, mut count, mut first) = (0u64, 0u64, true);
        loop {
            if braced && self.eat("}") {
                return Ok(count);
            }
            if !first {
                let more = self.is(",") && !(self.text(1) == "}" || !braced && matches!(self.text(1), "." | "["));
                if !more {
                    if !braced {
                        return Ok(count);
                    }
                    self.eat(",");
                    self.want("}")?;
                    return Ok(count);
                }
                if !braced && self.full(t, next) {
                    return Ok(count);
                }
                self.i += 1;
            }
            first = false;
            let at = self.i;
            // Designators: .x[3].y =
            let mut place: Option<(Ty, u64, Option<(u32, u32)>)> = None;
            while braced && (self.is("[") || self.is(".")) {
                let (ct, co) = place.take().map_or((t.clone(), 0), |p| (p.0, p.1));
                let outer = co == 0 && Rc::ptr_eq(&ct.k, &t.k);
                if self.eat(".") {
                    let Some(name) = self.ident() else { return self.err("expected a member name after `.'") };
                    let Some((i, f)) = ct.record().and_then(|r| r.find(&name)) else {
                        return self.err_at(at, format!("`{}' has no member `{name}'", ct.decl("")));
                    };
                    if outer {
                        next = i as u64;
                    }
                    place = Some((f.ty, co + f.off, f.bits));
                } else {
                    self.i += 1;
                    let i = self.constant()?;
                    self.want("]")?;
                    let K::Array(e, len) = &*ct.k else { return self.err_at(at, "this is not an array") };
                    if i < 0 || len.is_some_and(|n| i as u64 >= n) {
                        return self.err_at(at, "array index out of range");
                    }
                    if outer {
                        next = i as u64;
                    }
                    place = Some((e.clone(), co + i as u64 * e.size().unwrap_or(0), None));
                }
            }
            if place.is_some() {
                self.want("=")?;
            }
            let (et, eo, bits) = match place {
                Some(p) => p,
                None => {
                    // Skip nothing: unnamed bit-fields are not in the layout.
                    if self.full(t, next) {
                        return self.err_at(at, "too many initialisers");
                    }
                    match &*t.k {
                        K::Array(e, _) => (e.clone(), next * e.size().unwrap_or(0), None),
                        _ => {
                            let r = t.record().unwrap();
                            let f = r.body.borrow().as_ref().unwrap().fields[next as usize].clone();
                            (f.ty, f.off, f.bits)
                        }
                    }
                }
            };
            if bits.is_some() {
                let e = self.assign()?;
                self.assignable(&et, &e, at, "initialiser")?;
                let e = self.value(e);
                if let (None, Some(to), Some((shift, w))) = (&d, self.init.to.clone(), bits) {
                    let field = Ex { lval: true, bits: Some(w), shift, ..rvalue(et.clone(), None).addr(to.plus(off + eo)) };
                    let (code, _) = self.write_bits(&field, &e, at)?;
                    self.init.code.push((code, matches!(e.v, Some(Val::I(0)))));
                    self.init.clear = true;
                }
                self.store(&et, off + eo, bits, convert(e.v, &e.ty, &et), d, at)?;
            } else {
                self.init(&et, off + eo, d)?;
            }
            next += 1;
            count = count.max(next);
        }
    }

    fn full(&self, t: &Ty, next: u64) -> bool {
        match &*t.k {
            K::Array(_, n) => n.is_some_and(|n| next >= n),
            K::Rec(r) => match r.body.borrow().as_ref() {
                Some(l) => next >= if r.union { l.fields.len().min(1) } else { l.fields.len() } as u64,
                None => true,
            },
            _ => true,
        }
    }

    // ----- output

    fn finish(mut self) -> Module {
        // Compile only functions something can reach.
        let mut wanted: Vec<usize> = self.roots.iter().copied().collect();
        wanted.extend(self.funcs.iter().map(|f| f.global).filter(|&g| !self.globals[g].is_static));
        let mut reached = HashSet::new();
        while let Some(g) = wanted.pop() {
            if reached.insert(g) {
                if let Some(f) = self.funcs.iter().find(|f| f.global == g) {
                    wanted.extend(f.body.globals.values());
                }
            }
        }
        let mut data = String::new();
        for g in &mut self.globals {
            if g.ty.func().is_some() || !g.defined && !g.tentative {
                continue;
            }
            if let K::Array(e, None) = &*g.ty.k {
                g.ty = ty(K::Array(e.clone(), Some(1)));
            }
            data += &emit_global(g);
        }
        let mut funcs = std::mem::take(&mut self.funcs);
        funcs.retain(|f| reached.contains(&f.global));
        let low = self.low_file(&data, &funcs);
        let funcs = funcs.iter().map(|f| self.task(f)).collect();
        Module { data, funcs, warnings: self.warnings, low }
    }

    /// Give everything local a place, so the model does no arithmetic on it.
    fn frame(&self, f: &Func, b: &Body, arrivals: &[Arrival]) -> (Vec<String>, Vec<Region>, String, String) {
        let (mut lines, mut used) = (vec![], 0u64);
        let mut regions = vec![];
        let (mut stores, mut leave) = (String::new(), String::new());
        let mut slot = |what: String, var: Option<(&str, &Ty)>, size: u64, align: u64| -> i64 {
            used = (used + size).next_multiple_of(align);
            let base = used;
            lines.push(format!("  -{base}(%rbp): {what}\n"));
            if let Some((name, t)) = var {
                regions.push(Region { at: -(base as i64), size: size as i64, name: name.into(), scalar: low::scalar(t).is_some() });
                lines.extend(places(&b.text, name, t, |o| format!("{}(%rbp)", o as i64 - base as i64)));
            }
            -(base as i64)
        };
        if classes(&f.ret).is_none() && f.ret.record().is_some() {
            let at = slot("void *__result".into(), None, 8, 8);
            stores += &format!("    movq %rdi, {at}(%rbp)\n");
            leave = format!("    movq {at}(%rbp), %rax\n");
        }
        if f.variadic {
            let at = slot("register save area, 176 bytes".into(), None, 176, 16);
            stores.extend(INT_REGS.iter().zip(0..).map(|(r, i)| format!("    movq %{r}, {}(%rbp)\n", at + i * 8)));
            stores.extend((0..8).map(|i| format!("    movaps %xmm{i}, {}(%rbp)\n", at + 48 + i * 16)));
        }
        let mut params = vec![];
        for ((name, t), at) in f.params.iter().zip(arrivals) {
            let name = name.as_deref().unwrap_or("");
            match at {
                Arrival::Regs(regs) => {
                    let (size, record) = (t.size().unwrap_or(8), t.record().is_some());
                    // Whole registers are stored for structs.
                    let (size8, align) = if record { (size.next_multiple_of(8), 8) } else { (size, t.align()) };
                    let at = slot(low::variable(name, t), Some((name, t)), size8, align);
                    for (r, i) in regs.iter().zip(0..) {
                        let (op, r) = match (r.starts_with('x'), if record { 8 } else { size }) {
                            (true, 4) => ("movss", format!("%{r}")),
                            (true, _) => ("movsd", format!("%{r}")),
                            (_, n) => (match n { 1 => "movb", 2 => "movw", 4 => "movl", _ => "movq" }, sub_reg(r, n)),
                        };
                        stores += &format!("    {op} {r}, {}(%rbp)\n", at + i * 8);
                    }
                }
                Arrival::Stack(at) => {
                    params.push(format!("  {at}(%rbp): {}\n", low::variable(name, t)));
                    params.extend(places(&b.text, name, t, |o| format!("{}(%rbp)", at + o)));
                }
            }
        }
        for (_, name, t, align) in b.locals.iter().filter(|l| low::mentions(&b.text, &l.1)) {
            slot(low::variable(name, t), Some((name, t)), t.size().unwrap_or(0), *align);
        }
        // Intermediate values get slots of their own too.
        let mut free = used.next_multiple_of(8);
        let slots: Vec<String> = (1..=8).map(|i| format!("-{}(%rbp)", free + i * 8)).collect();
        lines.push(format!("  free 8-byte slots for intermediate values: {}\n", slots.join(", ")));
        free += 64;
        let total = (free + b.outgoing).next_multiple_of(16);
        if b.outgoing > 0 {
            lines.push("  0(%rsp) and up: only for arguments that travel on the stack; store them here, do not push\n".into());
        }
        params.extend(lines);
        let enter = format!("    pushq %rbp\n    movq %rsp, %rbp\n    subq ${total}, %rsp\n{stores}");
        (params, regions, enter, format!("{leave}    leave\n    ret\n"))
    }

    /// Everything in one file that gcc takes, with the global data as assembly.
    fn low_file(&self, data: &str, funcs: &[Func2]) -> String {
        let mut s = String::from("// gcc -x c -std=gnu17 -w -fpermissive -fno-builtin -fno-strict-aliasing -fwrapv -fno-pie -no-pie\n");
        s += "#define __copy __builtin_memmove\n#define __zero(to, n) __builtin_memset(to, 0, n)\n#define __va_start(l, last) __builtin_va_start(*(__builtin_va_list *)(l), last)\n";
        s += "#define __va_arg(l, t) __builtin_va_arg(*(__builtin_va_list *)(l), t)\n#define __va_end(l)\n#define __va_copy(to, from) __builtin_memcpy(to, from, 24)\n\n";
        let mut records: Vec<&Ty> = vec![];
        for t in funcs.iter().flat_map(|f| &f.body.records) {
            if !records.iter().any(|r| r.record().unwrap().name == t.record().unwrap().name) {
                records.push(t);
                let size = t.size().unwrap_or(0);
                // Only how it is passed matters.
                let parts: String = match classes(t) {
                    None => format!("_Alignas({}) char bytes[{size}]; ", t.align()),
                    Some(c) => c.iter().enumerate().map(|(i, sse)| match (sse, size - i as u64 * 8) {
                        (true, 8..) => format!("double p{i}; "),
                        (true, _) => format!("float p{i}; "),
                        (_, 8..) => format!("long p{i}; "),
                        (_, 4) => format!("int p{i}; "),
                        (_, n) => format!("char p{i}[{n}]; "),
                    }).collect(),
                };
                s += &format!("{} {{ {parts}}};\n", low::passed(t));
            }
        }
        let used: BTreeSet<usize> = funcs.iter().flat_map(|f| f.body.globals.values().copied().chain([f.global])).collect();
        let c_name = |sym: &str| sym.replace('.', "_");
        for g in used.iter().map(|&i| &self.globals[i]) {
            let name = c_name(&g.sym);
            let label = if name == g.sym { String::new() } else { format!(" __asm__(\"{}\")", g.sym) };
            s += &match g.ty.func() {
                Some(f) => format!("{}{label};\n", low::signature(f, &name, false)),
                None => format!("extern {}{label};\n", low::variable(&name, &g.ty)),
            };
        }
        s += "\n__asm__(\n";
        for l in data.lines() {
            s += &format!("    \"{}\\n\"\n", l.replace('\\', "\\\\").replace('"', "\\\""));
        }
        s += "    \".text\");\n";
        for f in funcs {
            let mut sig = Func { ret: f.sig.ret.clone(), params: f.sig.params.clone(), ..f.sig };
            let mut first = String::new();
            for (n, t) in sig.params.iter_mut().filter(|p| p.1.record().is_some()) {
                let name = n.clone().unwrap();
                *n = Some(format!("{name}__value").into());
                first += &format!("    char *{name} = (char *)&{name}__value;\n");
                let _ = t;
            }
            for (_, name, t, align) in f.body.locals.iter().filter(|l| low::mentions(&f.body.c_text, &l.1)) {
                first += &format!("    _Alignas({align}) {};\n", low::variable(name, t));
            }
            let mut text = f.body.c_text.clone();
            for g in f.body.globals.values().map(|&i| &self.globals[i].sym).filter(|s| s.contains('.')) {
                text = text.replace(g.as_str(), &c_name(g));
            }
            s += &format!("\n{} {{\n{first}{text}}}\n", low::signature(&sig, &self.globals[f.global].sym, true));
        }
        s
    }

    fn task(&self, f: &Func2) -> Task {
        let (g, b) = (&self.globals[f.global], &f.body);
        let name = g.sym.clone();
        let (c, chains) = low::chains(&b.text);
        let mut p = format!("Function `{name}'\n\n{} {{\n{}}}\n", low::signature(&f.sig, &name, true), c);
        let (text, arrivals) = convention(&f.sig, false);
        let (frame, regions, enter, leave) = self.frame(&f.sig, b, &arrivals);
        let mut section = |title: &str, lines: Vec<String>| {
            if !lines.is_empty() {
                p += &format!("\n{title}\n{}", lines.concat());
            }
        };
        section("Calling convention of this function:", vec![text]);
        section("Stack frame, already set up, with the parameters stored in it:", frame);
        section("Already written around your code:", vec![format!("{name}:\n{enter}.Lbody:\n    # your code, from the first statement on\n.Lreturn:\n{leave}")]);
        let (mut fns, mut vars, mut symbols) = (vec![], vec![], BTreeSet::from([name.clone()]));
        let mut facts = Facts::default();
        // What the frame holds already are the parameters.
        facts.registers = arrivals.iter().flat_map(|a| if let Arrival::Regs(r) = a { r.clone() } else { vec![] }).collect();
        if f.sig.variadic {
            facts.registers.extend(INT_REGS.iter().map(|r| r.to_string()).chain((0..8).map(|i| format!("xmm{i}"))));
            facts.registers.push("rax".into());
        }
        facts.empty = regions.iter().filter(|r| r.scalar && r.at < 0 && !f.sig.params.iter().any(|p| p.0.as_deref() == Some(&*r.name))).map(|r| (r.at, r.name.clone())).collect();
        for &i in b.globals.values() {
            let u = &self.globals[i];
            symbols.insert(u.sym.clone());
            if let Some(sig) = u.ty.func() {
                let regs: Vec<String> = convention(sig, true).1.into_iter().flat_map(|a| if let Arrival::Regs(r) = a { r } else { vec![] }).collect();
                let floats = regs.iter().filter(|r| r.starts_with('x')).count();
                let hidden = classes(&sig.ret).is_none() && sig.ret.record().is_some();
                let result = match &*sig.ret.k {
                    K::Void | K::Float(16) => vec![],
                    K::Float(_) => vec!["xmm0".to_string()],
                    K::Rec(_) if !hidden => result_regs(&sig.ret).unwrap_or_default(),
                    _ => vec!["rax".to_string()],
                };
                facts.calls.insert(u.sym.clone(), Callee { ints: regs.len() - floats + hidden as usize, floats, variadic: sig.variadic, result });
            }
            match u.ty.func() {
                Some(sig) => {
                    fns.push(format!("  {};\n", low::signature(sig, &u.sym, false)));
                    let floats = sig.params.iter().filter(|p| p.1.is_float()).count();
                    let mixed = floats > 0 && floats < sig.params.len();
                    let long = |t: &Ty| matches!(*t.k, K::Float(16));
                    if i != f.global && (mixed || long(&sig.ret) || sig.params.iter().any(|p| long(&p.1)) || sig.ret.record().is_some() || sig.params.iter().any(|p| p.1.record().is_some())) {
                        fns.push(convention(sig, true).0.lines().map(|l| format!("    {l}\n")).collect());
                    }
                }
                None => {
                    let access = match &*u.ty.k {
                        K::Array(..) | K::Rec(_) => format!("its address: leaq {}(%rip), %reg", u.sym),
                        _ => format!("its value is in memory at {}(%rip)", u.sym),
                    };
                    vars.push(format!("  {};  {access}\n", low::variable(&u.sym, &u.ty)));
                }
            }
        }
        section("Functions it uses:", fns);
        section("Global variables it uses, by symbol:", vars);
        let mut constants = String::new();
        let mut lines = vec![];
        for (i, (spelling, bytes, width)) in b.strings.iter().enumerate() {
            lines.push(format!("  .Lstr{i}: {spelling}  ({} bytes)\n", bytes.len()));
            constants += &format!("    .align {width}\n.Lstr{i}:\n{}", emit_bytes(bytes));
        }
        section("String literals, already in memory at these labels:", lines);
        let mut lines = vec![];
        for (i, (spelling, bytes)) in b.floats.iter().filter(|c| low::mentions(&b.text, &c.0)).enumerate() {
            lines.push(format!("  .Lflt{i}: {spelling}  ({})\n", match bytes.len() { 4 => "float", 16 => "long double", _ => "double" }));
            constants += &format!("    .align {}\n.Lflt{i}:\n{}", bytes.len(), emit_bytes(bytes));
        }
        section("Floating-point constants, already in memory at these labels:", lines);
        section("Structs passed by value:", b.records.iter().filter(|t| low::mentions(&low::uncommented(&b.text), &low::passed(t))).map(|t| format!("  {}: {} bytes\n", low::passed(t), t.size().unwrap_or(0))).collect());
        section("Loads through loaded pointers. In the C they have names; do these steps where the name stands, each time:", chains);
        if b.text.contains(" % ") || b.text.contains(" %= ") {
            section("Mind the remainder:", vec!["  a % b is in %edx (%rdx) after the division; %eax (%rax) holds a / b\n".into()]);
        }
        if b.varargs {
            section("A va_list is 24 bytes:", vec!["  offset 0: unsigned int gp_offset\n  offset 4: unsigned int fp_offset\n  offset 8: void *overflow_arg_area\n  offset 16: void *reg_save_area\n".into()]);
        }
        if p.contains("long double") {
            p += LONG_DOUBLE;
        }
        if !constants.is_empty() {
            constants = format!("    .section .rodata\n{constants}");
        }
        Task { name, global: !g.is_static, prompt: p, lines: c.lines().count() + 2, enter, leave, constants, symbols, frame: regions, facts }
    }
}

impl Data {
    fn put(&mut self, off: u64, b: &[u8]) {
        let end = off as usize + b.len();
        if self.bytes.len() < end {
            self.bytes.resize(end, 0);
        }
        self.bytes[off as usize..end].copy_from_slice(b);
        // A later designator can replace an address.
        let stale: Vec<u64> = self.relocs.range(off..end as u64).map(|r| *r.0).collect();
        stale.iter().for_each(|k| drop(self.relocs.remove(k)));
    }
}

/// Only for the functions that need it.
const LONG_DOUBLE: &str = "
A long double is an 80-bit x87 number in 16 bytes of memory. Use the x87 stack for it, and only for it:
  load, from memory only (store registers in a free slot first): fldt (long double), fldl (double), flds (float), fildl (int), fildll (long)
  an unsigned int is extended to a long before; an unsigned long needs 18446744073709551616.0 added if fildll took it for negative
  store and pop: fstpt, fstpl, fstps; as an integer, truncated: fisttpl (int), fisttpll (long)
  a op b: fldt a; fldt b; then for a + b faddp, a * b fmulp, a - b fsubrp, a / b fdivrp, each with %st, %st(1)
  (this is right in AT&T syntax: after these loads fsubp gives b - a and fdivp b / a); -a: fchs
  compare a with b: fldt b; fldt a; fucomip %st(1), %st; fstp %st(0); then the flags are as after ucomisd b, a
  as an argument it takes 16 bytes on the stack at a multiple of 16, also for variadic functions, and does not count in %al
  as a result it is in %st(0)
  va_arg takes it from overflow_arg_area rounded up to a multiple of 16 and moves that on by 16
  the x87 stack must be empty at every call and at the end, except for the result
";

fn hex_float(s: &str) -> Option<F80> {
    let (m, e) = s.split_once('p')?;
    let (i, f) = m.split_once('.').unwrap_or((m, ""));
    let digits = u64::from_str_radix(&format!("{i}{f}"), 16).ok()?;
    F80::scaled(digits, e.parse::<i32>().ok()?.checked_sub(4 * f.len() as i32)?)
}

fn emit_bytes(b: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        let zeros = b[i..].iter().take_while(|&&x| x == 0).count();
        if zeros >= 4 || i + zeros == b.len() {
            out += &format!("    .zero {zeros}\n");
            i += zeros;
            continue;
        }
        let printable = |x: u8| (32..127).contains(&x) || matches!(x, 9 | 10);
        let text = b[i..].iter().take_while(|&&x| printable(x)).count();
        if text >= 3 {
            let s: String = b[i..i + text]
                .iter()
                .map(|&x| match x {
                    b'\n' => "\\n".into(),
                    b'\t' => "\\t".into(),
                    b'"' | b'\\' => format!("\\{}", x as char),
                    _ => (x as char).to_string(),
                })
                .collect();
            let end = b.get(i + text) == Some(&0);
            out += &format!("    {} \"{s}\"\n", if end { ".string" } else { ".ascii" });
            i += text + end as usize;
            continue;
        }
        let n = (b.len() - i).min(8);
        let list: Vec<String> = b[i..i + n].iter().map(|x| x.to_string()).collect();
        out += &format!("    .byte {}\n", list.join(", "));
        i += n;
    }
    out
}

fn is_const(t: &Ty) -> bool {
    t.konst || matches!(&*t.k, K::Array(e, _) if is_const(e))
}

fn emit_global(g: &Global) -> String {
    let size = g.ty.size().unwrap_or(0);
    let align = g.align.max(g.ty.align());
    let zero = g.data.as_ref().is_none_or(|d| d.relocs.is_empty() && d.bytes.iter().all(|&b| b == 0));
    let section = match (is_const(&g.ty), zero) {
        (true, _) => ".section .rodata",
        (_, true) => ".bss",
        _ => ".data",
    };
    let mut s = format!("    {section}\n");
    if !g.is_static {
        s += &format!("    .globl {}\n", g.sym);
    }
    if !g.sym.starts_with(".L") {
        s += &format!("    .type {}, @object\n    .size {}, {size}\n", g.sym, g.sym);
    }
    s += &format!("    .align {align}\n{}:\n", g.sym);
    match &g.data {
        Some(d) if !zero => {
            let mut at = 0;
            for (&off, (sym, add)) in &d.relocs {
                s += &emit_bytes(&d.bytes[at..off as usize]);
                s += &format!("    .quad {sym}{}\n", if *add == 0 { String::new() } else { format!("{add:+}") });
                at = off as usize + 8;
            }
            s += &emit_bytes(&d.bytes[at..]);
        }
        _ => s += &format!("    .zero {size}\n"),
    }
    s
}

/// Ready-made addresses for the members of a variable that the function uses.
fn places(source: &str, name: &str, t: &Ty, at: impl Fn(u64) -> String) -> Vec<String> {
    if low::scalar(t).is_some() {
        return vec![];
    }
    let start = format!("{name} + ");
    let used: BTreeSet<u64> = source
        .match_indices(&start)
        .filter(|(i, _)| !source[..*i].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
        .filter_map(|(i, _)| {
            let rest = &source[i + start.len()..];
            let n = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
            if rest[n..].starts_with(['/', ')', ',']) { rest[..n].parse().ok().filter(|&o| o > 0) } else { None }
        })
        .collect();
    used.into_iter().map(|o| format!("    {}: {name} + {o}\n", at(o))).collect()
}

fn one_line(t: &[CTok]) -> String {
    t.iter().enumerate().map(|(i, t)| if i > 0 && (t.space || t.kind == Kind::Str) { format!(" {}", t.text) } else { t.text.to_string() }).collect()
}

//! The front end: parses and type-checks C, lays out all data, and turns every
//! function into a self-contained task for the model. Function bodies stay C.
use crate::pp::{CTok, Kind};
use crate::types::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

type Res<T> = Result<T, String>;

/// A translation unit, ready for the model.
pub struct Module {
    /// Assembly for all global data.
    pub data: String,
    pub funcs: Vec<Task>,
    pub warnings: Vec<String>,
}

/// One function to compile.
pub struct Task {
    pub name: String,
    pub global: bool,
    /// What the model gets to read.
    pub prompt: String,
    /// Assembly around the model's: the frame with all parameters stored, and the way out.
    pub enter: String,
    pub leave: String,
    /// Assembly for the constants the function uses.
    pub constants: String,
    /// Symbols from outside the function that it may use.
    pub symbols: BTreeSet<String>,
}

#[derive(Clone)]
enum Entity {
    Typedef(Ty),
    Enum(i64),
    /// Index into `globals`.
    Global(usize),
    Local(Ty),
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
    A(String, i64),
}

/// What is known about an expression.
#[derive(Clone)]
struct Ex {
    ty: Ty,
    lval: bool,
    bits: Option<u32>,
    v: Option<Val>,
    /// Address of an lvalue with static storage; no symbol means an absolute address.
    at: Option<(Option<String>, i64)>,
}

/// Everything a function body refers to.
#[derive(Default)]
struct Body {
    ret: Option<Ty>,
    /// Source spelling, bytes, element size.
    strings: Vec<(String, Vec<u8>, u64)>,
    floats: Vec<(String, Vec<u8>)>,
    records: Vec<Rc<Record>>,
    typedefs: BTreeMap<String, String>,
    enums: BTreeMap<String, i64>,
    globals: BTreeMap<String, usize>,
    sizes: Vec<(String, u64)>,
    /// Constant expressions: first token, end, value.
    folded: Vec<(usize, usize, String)>,
    /// How far pointer arithmetic moves, by type.
    steps: BTreeMap<String, u64>,
    labels: HashSet<Rc<str>>,
    gotos: Vec<(Rc<str>, usize)>,
    /// What needs space in the stack frame, and the token that declares it.
    locals: Vec<(usize, String, Ty, u64)>,
    /// Sizes of the structs that calls return.
    results: Vec<u64>,
    /// Room for the arguments of any one call that travel on the stack.
    outgoing: u64,
    loops: u32,
    switches: u32,
}

struct Func2 {
    global: usize,
    source: String,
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
    anon: usize,
    va_list: Ty,
    warnings: Vec<String>,
}

const KEYWORDS: &str = " auto break case char const continue default do double else enum extern float for goto if inline int long register restrict return short signed sizeof static struct switch typedef union unsigned void volatile while _Alignas _Alignof _Atomic _Bool _Complex _Generic _Noreturn _Static_assert _Thread_local __inline __inline__ __restrict __restrict__ __const __const__ __volatile__ __volatile __signed__ __signed __attribute__ __attribute __asm__ __asm asm __typeof__ __typeof typeof __alignof__ __extension__ __int128 ";
const TYPE_WORDS: &str = " auto char const double enum extern float inline int long register restrict short signed static struct typedef union unsigned void volatile _Alignas _Atomic _Bool _Complex _Noreturn _Thread_local __inline __inline__ __restrict __restrict__ __const __const__ __volatile__ __volatile __signed__ __signed __attribute__ __attribute __typeof__ __typeof typeof __extension__ __int128 ";

fn listed(list: &str, w: &str) -> bool {
    list.contains(&format!(" {w} "))
}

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

/// Constant conversion.
fn convert(v: Option<Val>, from: &Ty, to: &Ty) -> Option<Val> {
    Some(match (v?, to.is_float()) {
        (Val::F(f), true) => Val::F(if to.size() == Some(4) { f as f32 as f64 } else { f }),
        (Val::F(f), false) if matches!(*to.k, K::Bool) => Val::I((f != 0.0) as i64),
        (Val::F(f), false) if to.size() == Some(8) && !to.is_signed() => Val::I(f as u64 as i64),
        (Val::F(f), false) => Val::I(wrap(f as i64, to)),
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
    Ex { ty, lval: false, bits: None, v, at: None }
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
        anon: 0,
        va_list: ty(K::Array(ty(K::Rec(Rc::new(tag))), Some(1))),
        warnings: vec![],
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
    /// Remember a record whose layout the model needs, and those inside it.
    fn note(&mut self, t: &Ty) {
        match &*t.k {
            K::Array(e, _) => self.note(e),
            K::Rec(r) if r.body.borrow().is_some() => {
                let Some(b) = self.body.as_mut() else { return };
                if b.records.iter().any(|x| Rc::ptr_eq(x, r)) {
                    return;
                }
                b.records.push(r.clone());
                self.note_members(r);
            }
            _ => {}
        }
    }
    /// Remember that a pointer to this type is calculated with.
    fn note_step(&mut self, t: &Ty) {
        self.note(t);
        if let (Some(size @ 2..), Some(b)) = (t.size(), self.recording()) {
            b.steps.insert(t.unqual().decl("*"), size);
        }
    }
    fn note_members(&mut self, r: &Record) {
        for f in &r.body.borrow().as_ref().unwrap().fields {
            match &*f.ty.k {
                K::Rec(inner) if f.name.is_none() => self.note_members(inner),
                _ => self.note(&f.ty),
            }
        }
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
        let mut konst = false;
        loop {
            self.attributes()?;
            let w = self.text(0).to_string();
            match w.as_str() {
                "typedef" => s.typedef = true,
                "extern" => s.ext = true,
                "static" => s.stat = true,
                "inline" | "__inline" | "__inline__" => s.inline = true,
                "const" | "__const" | "__const__" => konst = true,
                "volatile" | "__volatile__" | "__volatile" | "restrict" | "__restrict" | "__restrict__" | "register" | "auto" | "_Noreturn" | "__extension__" => {}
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
                        let t = t.clone();
                        if let Some(b) = self.body.as_mut() {
                            b.typedefs.insert(w.clone(), t.decl(&w));
                        }
                        found = Some(t);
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
                    "volatile" | "__volatile__" | "__volatile" | "restrict" | "__restrict" | "__restrict__" => {}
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
        self.scopes.push(Scope::default());
        loop {
            if self.eat("...") {
                f.variadic = true;
                break;
            }
            if !self.is_type(0) {
                return self.err("expected a parameter type (old-style definitions are not supported)");
            }
            let base = self.specifiers()?.1;
            let (name, t) = self.declarator(base)?;
            self.attributes()?;
            let t = match &*t.k {
                K::Array(e, _) => ptr(e.clone()),
                K::Func(_) => ptr(t),
                _ => t,
            };
            if t.is_void() {
                return self.err("a parameter cannot be void");
            }
            if let Some(n) = &name {
                self.bind(n, Entity::Local(t.clone()));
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
        let start = self.i;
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
                    return self.function(g, &t, start, at);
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
        let r = self.initializer(t, Some(&mut d));
        self.body = body;
        let t = r?;
        d.bytes.resize(t.size().unwrap_or(0) as usize, 0);
        self.globals[g].ty = t;
        self.globals[g].data = Some(d);
        self.globals[g].defined = true;
        Ok(())
    }

    fn function(&mut self, g: usize, t: &Ty, start: usize, at: usize) -> Res<()> {
        let f = t.func().unwrap();
        self.body = Some(Body { ret: Some(f.ret.clone()), ..Default::default() });
        self.scopes.push(Scope::default());
        for (name, t) in &f.params {
            let Some(name) = name else { return self.err_at(at, "a parameter has no name") };
            self.complete(t, at)?;
            self.bind(name, Entity::Local(t.clone()));
        }
        if !f.ret.is_void() {
            self.complete(&f.ret, at)?;
        }
        self.i += 1;
        while !self.eat("}") {
            self.statement()?;
        }
        self.scopes.pop();
        let body = self.body.take().unwrap();
        if let Some((l, at)) = body.gotos.iter().find(|(l, _)| !body.labels.contains(l)) {
            return self.err_at(*at, format!("no label `{l}' in this function"));
        }
        let source = source(&self.t[start..self.i], start, &body.folded);
        self.funcs.push(Func2 { global: g, source, body });
        Ok(())
    }

    /// The type of an object must be complete and something the assembler can handle.
    fn complete(&mut self, t: &Ty, at: usize) -> Res<()> {
        self.no_vla(t, at)?;
        if t.size().is_none() {
            return self.err_at(at, format!("`{}' is an incomplete type", t.decl("")));
        }
        if matches!(*t.k, K::Float(16)) {
            return self.err_at(at, "long double is not supported");
        }
        self.note(t);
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
                self.bind(&name, Entity::Local(t.clone()));
                let mut t = t;
                if self.eat("=") {
                    t = self.initializer(&t, None)?;
                    if let K::Array(_, Some(_)) = &*t.k {
                        let text = name.to_string();
                        self.body.as_mut().unwrap().sizes.push((text, t.size().unwrap_or(0)));
                    }
                    self.bind(&name, Entity::Local(t.clone()));
                }
                self.complete(&t, at)?;
                self.local(at, name.to_string(), &t, spec.align)?;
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

    fn condition(&mut self) -> Res<()> {
        self.want("(")?;
        let at = self.i;
        let e = self.expr()?;
        self.scalar(&e, at)?;
        self.want(")")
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
                self.condition()?;
                self.scoped(|p| p.statement())?;
                if self.eat("else") { self.scoped(|p| p.statement()) } else { Ok(()) }
            }
            "while" => {
                self.condition()?;
                self.scoped(|p| p.looped())
            }
            "do" => {
                self.scoped(|p| p.looped())?;
                if !self.eat("while") {
                    return self.err("expected `while' after the body of `do'");
                }
                self.condition()?;
                self.want(";")
            }
            "for" => self.scoped(|p| {
                p.want("(")?;
                if p.is_type(0) {
                    p.local_declaration()?;
                } else if !p.eat(";") {
                    p.expr()?;
                    p.want(";")?;
                }
                if !p.is(";") {
                    let at = p.i;
                    let e = p.expr()?;
                    p.scalar(&e, at)?;
                }
                p.want(";")?;
                if !p.is(")") {
                    p.expr()?;
                }
                p.want(")")?;
                p.looped()
            }),
            "switch" => {
                self.want("(")?;
                let e = self.expr()?;
                if !e.ty.is_int() {
                    return self.err_at(at, "switch needs an integer");
                }
                self.want(")")?;
                self.body.as_mut().unwrap().switches += 1;
                self.scoped(|p| p.statement())?;
                self.body.as_mut().unwrap().switches -= 1;
                Ok(())
            }
            "case" | "default" => {
                if body.switches == 0 {
                    return self.err_at(at, format!("`{word}' outside of a switch"));
                }
                if word == "case" {
                    self.case_label()?;
                    if self.eat("...") {
                        self.case_label()?;
                    }
                }
                self.want(":")?;
                if self.is("}") { Ok(()) } else { self.statement() }
            }
            "break" | "continue" => {
                if body.loops == 0 && (word == "continue" || body.switches == 0) {
                    return self.err_at(at, format!("`{word}' outside of a loop"));
                }
                self.want(";")
            }
            "goto" => {
                let Some(l) = self.ident() else { return self.err("expected a label after goto") };
                self.body.as_mut().unwrap().gotos.push((l, at));
                self.want(";")
            }
            "return" => {
                let ret = body.ret.clone().unwrap();
                if self.eat(";") {
                    if !ret.is_void() {
                        self.warn(at, "return without a value in a function that returns one");
                    }
                    return Ok(());
                }
                let e = self.expr()?;
                if ret.is_void() {
                    if !e.ty.is_void() {
                        return self.err_at(at, "return with a value in a void function");
                    }
                } else {
                    self.assignable(&ret, &e, at, "return value")?;
                }
                self.want(";")
            }
            "asm" | "__asm__" | "__asm" => self.err_at(at, "inline assembly is not supported"),
            "else" => self.err_at(at, "`else' without `if'"),
            _ => {
                self.i = at;
                self.expr()?;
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
        match &*e.ty.k {
            K::Array(t, _) => rvalue(ptr(t.clone()), v),
            K::Func(_) => rvalue(ptr(e.ty.clone()), v),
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
            let r = self.assign()?;
            e = self.value(r);
            e.v = None;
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
        if op == "=" {
            self.assignable(&l.ty, &r, at, "assignment")?;
        } else {
            let left = Ex { v: None, at: None, ..self.value(l.clone()) };
            let r = self.binary_result(&op[..op.len() - 1], left, r, at)?;
            self.assignable(&l.ty, &r, at, "assignment")?;
        }
        Ok(rvalue(l.ty.unqual(), None))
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

    /// The model gets to see the value of a constant expression in its place.
    fn fold(&mut self, start: usize, e: &Ex) {
        let (Some(Val::I(v)), true) = (&e.v, e.ty.is_int()) else { return };
        let end = self.i;
        // `5`, `-1` and `(N)` are fine as they are.
        let parts = self.t[start..end].iter().filter(|t| !matches!(&*t.text, "(" | ")")).count();
        if parts < 3 && !self.t[start].text.starts_with("sizeof") {
            return;
        }
        let long = if e.ty.size() == Some(8) { "l" } else { "" };
        let value = if e.ty.is_signed() { format!("{v}{long}") } else { format!("{}u{long}", *v as u64) };
        if let Some(b) = self.recording() {
            b.folded.retain(|f| f.0 < start || f.1 > end);
            b.folded.push((start, end, value));
        }
    }

    fn ternary(&mut self) -> Res<Ex> {
        let at = self.i;
        let e = self.ternary_parts(at)?;
        self.fold(at, &e);
        Ok(e)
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
        let a = if self.is(":") { c.clone() } else { self.expr()? };
        let a = self.value(a);
        self.unevaluated -= dead_a;
        self.want(":")?;
        self.unevaluated += dead_b;
        let b = self.ternary()?;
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
            Some(Val::I(0)) => convert(b.v, &b.ty, &t),
            Some(Val::F(f)) if f == 0.0 => convert(b.v, &b.ty, &t),
            Some(_) => convert(a.v, &a.ty, &t),
            None => None,
        };
        Ok(rvalue(t, v))
    }

    fn binary(&mut self, min: usize) -> Res<Ex> {
        const LEVELS: [&[&str]; 10] =
            [&["||"], &["&&"], &["|"], &["^"], &["&"], &["==", "!="], &["<", ">", "<=", ">="], &["<<", ">>"], &["+", "-"], &["*", "/", "%"]];
        let start = self.i;
        let mut l = self.cast()?;
        loop {
            self.fold(start, &l);
            let at = self.i;
            let op = self.text(0).to_string();
            let Some(prec) = LEVELS.iter().position(|o| o.contains(&op.as_str())).filter(|&p| p >= min) else { return Ok(l) };
            self.i += 1;
            let r = self.binary(prec + 1)?;
            l = self.binary_result(&op, l, r, at)?;
        }
    }

    fn binary_result(&mut self, op: &str, l: Ex, r: Ex, at: usize) -> Res<Ex> {
        let (l, r) = (self.value(l), self.value(r));
        let bad = |p: &Self| p.err_at(at, format!("`{op}' cannot combine `{}' and `{}'", l.ty.decl(""), r.ty.decl("")));
        let truth = |v: Option<bool>| Ok(rvalue(int_(true), v.map(|b| Val::I(b as i64))));
        if op == "&&" || op == "||" {
            if !l.ty.is_scalar() || !r.ty.is_scalar() {
                return bad(self);
            }
            let known = |e: &Ex| match e.v {
                Some(Val::I(i)) => Some(i != 0),
                Some(Val::F(f)) => Some(f != 0.0),
                Some(Val::A(..)) => Some(true),
                None => None,
            };
            return truth(match (op, known(&l), known(&r)) {
                ("&&", Some(false), _) => Some(false),
                ("||", Some(true), _) => Some(true),
                (_, Some(_), b) => b,
                _ => None,
            });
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
                return truth(None);
            }
            // Pointer arithmetic; void counts as one byte, as in GNU C.
            let step = |t: &Ty| if t.is_void() || t.func().is_some() { Some(1) } else { t.size() };
            let (p, n, pt) = match (&lp, &rp, op) {
                (Some(a), Some(b), "-") if a.compat(b) => {
                    self.note_step(a);
                    let (Some(size), v) = (step(a), (&l.v, &r.v)) else { return bad(self) };
                    let v = match v {
                        (Some(Val::A(s, x)), Some(Val::A(t, y))) if s == t && size > 0 => Some(Val::I((x - y) / size as i64)),
                        (Some(Val::I(x)), Some(Val::I(y))) if size > 0 => Some(Val::I((x - y) / size as i64)),
                        _ => None,
                    };
                    return Ok(rvalue(long(true), v));
                }
                (Some(t), None, "+" | "-") if r.ty.is_int() => (&l, &r, t),
                (None, Some(t), "+") if l.ty.is_int() => (&r, &l, t),
                _ => return bad(self),
            };
            let Some(size) = step(pt) else { return self.err_at(at, "arithmetic on a pointer to an incomplete type") };
            self.note_step(pt);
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
            return Ok(rvalue(p.ty.clone(), v));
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
                    }));
                }
                let v = match op {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    _ => a / b,
                };
                convert(Some(Val::F(v)), &t, &t)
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
                    }));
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
        if compare { truth(None) } else { Ok(rvalue(t, v)) }
    }

    /// Values the assembler has no instructions for.
    fn usable(&self, t: &Ty, at: usize) -> Res<()> {
        if self.body.is_some() && self.unevaluated == 0 && matches!(*t.k, K::Float(16)) {
            return self.err_at(at, "long double is not supported");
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
            return Ok(rvalue(void(), None));
        }
        self.usable(&t, at)?;
        let float_ptr = |a: &Ty, b: &Ty| a.is_float() && b.pointee().is_some();
        if !t.is_scalar() && !(t.record().is_some() && t.compat(&e.ty)) || !e.ty.is_scalar() && t.is_scalar() || float_ptr(&t, &e.ty) || float_ptr(&e.ty, &t) {
            return self.err_at(at, format!("cannot cast `{}' to `{}'", e.ty.decl(""), t.decl("")));
        }
        let v = convert(e.v, &e.ty, &t);
        Ok(rvalue(t.unqual(), v))
    }

    fn unary(&mut self) -> Res<Ex> {
        let at = self.i;
        let op = self.text(0).to_string();
        match op.as_str() {
            "++" | "--" => {
                self.i += 1;
                let e = self.unary()?;
                self.step(e, at)
            }
            "&" => {
                self.i += 1;
                let e = self.cast()?;
                if e.bits.is_some() || !e.lval && e.ty.func().is_none() {
                    return self.err_at(at, "cannot take the address of this");
                }
                let v = e.at.map(|(s, o)| s.map_or(Val::I(o), |s| Val::A(s, o)));
                Ok(rvalue(ptr(e.ty), v))
            }
            "*" => {
                self.i += 1;
                let e = self.cast()?;
                self.deref(e, at)
            }
            "+" | "-" | "~" | "!" => {
                self.i += 1;
                let start = self.i;
                let literal = self.t.get(self.i).map_or(String::new(), |t| t.text.to_string());
                let known = self.recording().map_or(0, |b| b.floats.len());
                let e = self.cast()?;
                let e = self.value(e);
                if op == "!" {
                    self.scalar(&e, at)?;
                    let v = match e.v {
                        Some(Val::I(i)) => Some(Val::I((i == 0) as i64)),
                        Some(Val::F(f)) => Some(Val::I((f == 0.0) as i64)),
                        Some(Val::A(..)) => Some(Val::I(0)),
                        None => None,
                    };
                    return Ok(rvalue(int_(true), v));
                }
                if !e.ty.is_arith() || op == "~" && !e.ty.is_int() {
                    return self.err_at(at, format!("`{op}' cannot be applied to `{}'", e.ty.decl("")));
                }
                self.usable(&e.ty, at)?;
                let t = Self::promote(&e);
                // `-2.9` is one constant for the model, or it may forget the minus.
                if let (true, Some(b)) = (op == "-" && !e.ty.is_int() && self.i == start + 1, self.recording()) {
                    if let Some(k) = b.floats.iter().position(|f| f.0 == literal) {
                        let (name, mut bytes) = b.floats[k].clone();
                        *bytes.last_mut().unwrap() ^= 0x80;
                        if b.floats.len() > known {
                            b.floats.pop();
                        }
                        let name = format!("-{name}");
                        if !b.floats.iter().any(|f| f.0 == name) {
                            b.floats.push((name, bytes));
                        }
                    }
                }
                let v = match (op.as_str(), convert(e.v, &e.ty, &t)) {
                    ("-", Some(Val::I(i))) => Some(Val::I(wrap(i.wrapping_neg(), &t))),
                    ("-", Some(Val::F(f))) => Some(Val::F(-f)),
                    ("~", Some(Val::I(i))) => Some(Val::I(wrap(!i, &t))),
                    (_, v) => v,
                };
                Ok(rvalue(t, v))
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

    fn step(&mut self, e: Ex, at: usize) -> Res<Ex> {
        self.modifiable(&e, at)?;
        if !e.ty.is_scalar() {
            return self.err_at(at, "++ and -- need a number or a pointer");
        }
        if let Some(t) = e.ty.pointee().cloned() {
            if t.size().is_none() && !t.is_void() {
                return self.err_at(at, "arithmetic on a pointer to an incomplete type");
            }
            self.note_step(&t);
        }
        Ok(rvalue(e.ty.unqual(), None))
    }

    fn deref(&mut self, e: Ex, at: usize) -> Res<Ex> {
        let e = self.value(e);
        let Some(t) = e.ty.pointee().cloned() else { return self.err_at(at, format!("`{}' is not a pointer", e.ty.decl(""))) };
        if t.is_void() {
            return self.err_at(at, "cannot dereference a void pointer");
        }
        self.note(&t);
        let place = match e.v {
            Some(Val::A(s, o)) => Some((Some(s), o)),
            Some(Val::I(o)) => Some((None, o)),
            _ => None,
        };
        Ok(Ex { lval: t.func().is_none(), ty: t, bits: None, v: None, at: place })
    }

    fn member(&mut self, e: Ex, at: usize) -> Res<Ex> {
        let Some(name) = self.ident() else { return self.err("expected a member name") };
        let Some(r) = e.ty.record().cloned() else { return self.err_at(at, format!("`{}' has no members", e.ty.decl(""))) };
        if r.body.borrow().is_none() {
            return self.err_at(at, format!("`{}' is incomplete", r.name));
        }
        let Some((_, f)) = r.find(&name) else { return self.err_at(self.i - 1, format!("`{}' has no member `{name}'", r.name)) };
        self.note(&e.ty);
        let mut t = f.ty.clone();
        t.konst |= e.ty.konst;
        Ok(Ex { ty: t, lval: e.lval, bits: f.bits.map(|b| b.1), v: None, at: e.at.map(|(s, o)| (s, o + f.off as i64)) })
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
                    self.i += 1;
                    e = self.step(e, at)?;
                }
                _ => return Ok(e),
            }
        }
    }

    fn call(&mut self, f: Ex, at: usize) -> Res<Ex> {
        let f = self.value(f);
        let Some(t) = f.ty.pointee().filter(|t| t.func().is_some()).cloned() else { return self.err_at(at, "this is not a function") };
        let sig = t.func().unwrap();
        let (mut n, mut outgoing) = (0, 0);
        while !self.is(")") {
            let here = self.i;
            let a = self.assign()?;
            let a = self.value(a);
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
            n += 1;
            // An upper bound: small structs may fit into registers.
            outgoing += if a.ty.record().is_some() { a.ty.size().unwrap_or(0).next_multiple_of(8) } else if n > 6 { 8 } else { 0 };
            if !self.eat(",") {
                break;
            }
        }
        self.want(")")?;
        if n < sig.params.len() {
            return self.err_at(at, format!("too few arguments: `{}'", t.decl("f")));
        }
        self.usable(&sig.ret, at)?;
        self.note(&sig.ret);
        let size = sig.ret.record().and_then(|_| sig.ret.size()).unwrap_or(0);
        if let Some(b) = self.recording() {
            if size > 0 {
                b.results.push(size);
            }
            b.outgoing = b.outgoing.max(outgoing);
        }
        Ok(rvalue(sig.ret.clone(), None))
    }

    fn number(&mut self, s: &str, at: usize) -> Res<Ex> {
        let l = s.to_lowercase().replace('\'', "");
        let hex = l.starts_with("0x");
        if l.contains('.') || !hex && l.contains('e') || hex && l.contains('p') {
            let (body, size) = match l.strip_suffix(['f', 'l']) {
                Some(b) if !hex || l.contains('p') => (b, if l.ends_with('f') { 4 } else { 16 }),
                _ => (l.as_str(), 8),
            };
            let v = if hex { hex_float(&body[2..]) } else { body.parse::<f64>().ok() };
            let Some(mut v) = v else { return self.err_at(at, format!("bad number `{s}'")) };
            if size == 4 && !hex {
                v = body.parse::<f32>().unwrap() as f64;
            }
            let t = float(size);
            self.usable(&t, at)?;
            let bytes = if size == 4 { (v as f32).to_le_bytes().to_vec() } else { v.to_le_bytes().to_vec() };
            if let Some(b) = self.recording().filter(|b| !b.floats.iter().any(|f| f.0 == s)) {
                b.floats.push((s.to_string(), bytes));
            }
            return Ok(rvalue(t, Some(Val::F(v))));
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
        Ok(rvalue(t, Some(Val::I(v as i64))))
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
        let sym = if self.unevaluated > 0 {
            None
        } else if let Some(b) = self.body.as_mut() {
            if !b.strings.iter().any(|s| s.0 == spelling) {
                b.strings.push((spelling, bytes, width));
            }
            None
        } else {
            Some(self.anonymous(t.clone(), Data { bytes, relocs: BTreeMap::new() }, true))
        };
        Ex { ty: t, lval: true, bits: None, v: None, at: sym.map(|s| (Some(s), 0)) }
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
                return Ok(rvalue(int_(true), Some(Val::I(v))));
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
                    let t = self.initializer(&t, None)?;
                    self.complete(&t, at)?;
                    self.local(at, format!("compound literal ({})", t.decl("")), &t, 0)?;
                    return Ok(Ex { ty: t, lval: true, bits: None, v: None, at: None });
                }
                let mut d = Data::default();
                let t = self.initializer(&t, Some(&mut d))?;
                d.bytes.resize(t.size().unwrap_or(0) as usize, 0);
                let s = self.anonymous(t.clone(), d, t.konst);
                return Ok(Ex { ty: t, lval: true, bits: None, v: None, at: Some((Some(s), 0)) });
            }
            "(" if self.text(1) == "{" && self.body.is_some() => {
                // GNU statement expression: the value of the last statement.
                self.i += 2;
                self.scopes.push(Scope::default());
                let mut last = rvalue(void(), None);
                while !self.eat("}") {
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
                self.want(")")?;
                return Ok(last);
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
            Some(Entity::Local(t)) => Ok(Ex { ty: t, lval: true, bits: None, v: None, at: None }),
            Some(Entity::Enum(v)) => {
                if let Some(b) = self.recording() {
                    b.enums.insert(name.to_string(), v);
                }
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
                Ok(Ex { lval: t.func().is_none(), ty: t, bits: None, v: None, at: Some((Some(sym), 0)) })
            }
            Some(Entity::Typedef(_)) => self.err_at(at, format!("`{name}' is a type, not a value")),
            None if matches!(&*name, "__func__" | "__FUNCTION__" | "__PRETTY_FUNCTION__") && self.body.is_some() => {
                let f = self.globals.iter().rev().find(|g| g.defined && g.ty.func().is_some()).map_or(String::new(), |g| g.sym.clone());
                let bytes = [f.as_bytes(), &[0]].concat();
                Ok(self.string_object(name.to_string(), bytes, char_()))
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
                let mut e = self.member(Ex { ty: t, lval: true, bits: None, v: None, at: Some((None, 0)) }, at)?;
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
                self.assign()?;
                self.want(",")?;
                let t = self.type_name()?;
                self.complete(&t, at)?;
                rvalue(t, None)
            }
            "__builtin_va_start" | "__builtin_va_end" | "__builtin_va_copy" => {
                while !self.is(")") {
                    self.assign()?;
                    self.eat(",");
                }
                rvalue(void(), None)
            }
            _ => return self.err_at(at, format!("`{name}' is not supported")),
        };
        self.want(")")?;
        let va = self.va_list.clone();
        self.note(&va);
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
    fn initializer(&mut self, t: &Ty, mut d: Option<&mut Data>) -> Res<Ty> {
        let n = self.init(t, 0, &mut d)?;
        if let K::Array(e, None) = &*t.k {
            return Ok(Ty { konst: t.konst, ..ty(K::Array(e.clone(), Some(n))) });
        }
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
                    None => drop(self.string_object(spelling, bytes, st)),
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
                let e = self.assign()?;
                if t.compat(&e.ty) {
                    return if d.is_some() { self.err_at(at, "initialiser is not a constant") } else { Ok(0) };
                }
                self.warnings.truncate(warnings);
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
            (Some(Val::F(f)), None) if size == 4 => d.put(off, &(f as f32).to_le_bytes()),
            (Some(Val::F(f)), None) if size == 8 => d.put(off, &f.to_le_bytes()),
            (Some(Val::F(_)), None) => return self.err_at(at, "long double is not supported"),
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
        let funcs = std::mem::take(&mut self.funcs);
        let funcs = funcs.iter().filter(|f| reached.contains(&f.global)).map(|f| self.task(f)).collect();
        Module { data, funcs, warnings: self.warnings }
    }

    /// Give everything local a place, so the model does no arithmetic on it.
    fn frame(&self, f: &Func, b: &Body, arrivals: &[Arrival]) -> (Vec<String>, String, String) {
        let (mut lines, mut used, mut seen) = (vec![], 0u64, HashMap::<String, u32>::new());
        let (mut stores, mut leave) = (String::new(), String::new());
        let mut slot = |name: &str, t: Option<&Ty>, size: u64, align: u64| -> i64 {
            used = (used + size).next_multiple_of(align);
            let n = seen.entry(name.to_string()).and_modify(|n| *n += 1).or_insert(1);
            let which = if *n > 1 { format!(" (declaration {n} of this name)") } else { String::new() };
            let base = used;
            lines.push(format!("  -{base}(%rbp): {name}{which}, {size} bytes\n"));
            if let Some(t) = t {
                lines.extend(places(name, t, |o| format!("{}(%rbp)", o as i64 - base as i64)));
            }
            -(base as i64)
        };
        if classes(&f.ret).is_none() && f.ret.record().is_some() {
            let at = slot("address of the space for the result", None, 8, 8);
            stores += &format!("    movq %rdi, {at}(%rbp)\n");
            leave = format!("    movq {at}(%rbp), %rax\n");
        }
        if f.variadic {
            let at = slot("register save area", None, 176, 16);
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
                    let at = if record { slot(name, Some(t), size.next_multiple_of(8), 8) } else { slot(name, Some(t), size, t.align()) };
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
                    params.push(format!("  {at}(%rbp): {name}, {} bytes\n", t.size().unwrap_or(8)));
                    params.extend(places(name, t, |o| format!("{}(%rbp)", at + o)));
                }
            }
        }
        for (_, name, t, align) in &b.locals {
            slot(name, Some(t), t.size().unwrap_or(0), *align);
        }
        // Intermediate values get slots of their own too.
        let mut free = used.next_multiple_of(8);
        let slots: Vec<String> = (1..=8).map(|i| format!("-{}(%rbp)", free + i * 8)).collect();
        lines.push(format!("  free 8-byte slots for intermediate values: {}\n", slots.join(", ")));
        free += 64;
        for (i, size) in b.results.iter().enumerate() {
            free = (free + size).next_multiple_of(16);
            lines.push(format!("  -{free}(%rbp): free, {size} bytes, for the struct result of call {}\n", i + 1));
        }
        let total = (free + b.outgoing).next_multiple_of(16);
        if b.outgoing > 0 {
            lines.push("  0(%rsp) and up: only for arguments that travel on the stack; store them here, do not push\n".into());
        }
        params.extend(lines);
        let enter = format!("    pushq %rbp\n    movq %rsp, %rbp\n    subq ${total}, %rsp\n{stores}");
        (params, enter, format!("{leave}    leave\n    ret\n"))
    }

    fn task(&self, f: &Func2) -> Task {
        let (g, b) = (&self.globals[f.global], &f.body);
        let name = g.sym.clone();
        let mut p = format!("Function `{name}'\n\n{}", f.source);
        let (text, arrivals) = convention(g.ty.func().unwrap(), false);
        let (frame, enter, leave) = self.frame(g.ty.func().unwrap(), b, &arrivals);
        let mut section = |title: &str, lines: Vec<String>| {
            if !lines.is_empty() {
                p += &format!("\n{title}\n{}", lines.concat());
            }
        };
        section("Calling convention of this function:", vec![text]);
        section("Stack frame, already set up, with the parameters stored in it:", frame);
        section("Already written around your code:", vec![format!("{name}:\n{enter}.Lbody:\n    # your code, from the first statement on\n.Lreturn:\n{leave}")]);
        let (mut fns, mut vars, mut symbols) = (vec![], vec![], BTreeSet::from([name.clone()]));
        for (source_name, &i) in &b.globals {
            let u = &self.globals[i];
            symbols.insert(u.sym.clone());
            match u.ty.func() {
                Some(sig) => {
                    fns.push(format!("  {};\n", u.ty.decl(&u.sym)));
                    if i != f.global && (sig.ret.record().is_some() || sig.params.iter().any(|p| p.1.record().is_some())) {
                        fns.push(convention(sig, true).0.lines().map(|l| format!("    {l}\n")).collect());
                    }
                }
                None => {
                    let alias = if *source_name == u.sym { String::new() } else { format!("  (called `{source_name}' in the source)") };
                    let access = match &*u.ty.k {
                        K::Array(..) => format!("used as a pointer to its first element: leaq {}(%rip), %reg", u.sym),
                        K::Rec(_) => format!("its address: leaq {}(%rip), %reg", u.sym),
                        _ => format!("its value is in memory at {}(%rip)", u.sym),
                    };
                    vars.push(format!("  {};{alias}  {access}\n", u.ty.decl(&u.sym)));
                    vars.extend(places(source_name, &u.ty, |o| if o == 0 { format!("{}(%rip)", u.sym) } else { format!("{}+{o}(%rip)", u.sym) }));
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
        for (i, (spelling, bytes)) in b.floats.iter().enumerate() {
            lines.push(format!("  .Lflt{i}: {spelling}  ({})\n", if bytes.len() == 4 { "float" } else { "double" }));
            constants += &format!("    .align {}\n.Lflt{i}:\n{}", bytes.len(), emit_bytes(bytes));
        }
        section("Floating-point constants, already in memory at these labels:", lines);
        section("Types:", b.typedefs.values().map(|t| format!("  typedef {t};\n")).collect());
        section("Layouts:", b.records.iter().map(|r| r.describe()).collect());
        section("Enum constants:", b.enums.iter().filter(|(n, _)| f.source.contains(n.as_str())).map(|(n, v)| format!("  {n} = {v}\n")).collect());
        section("Pointer arithmetic, bytes per step:", b.steps.iter().map(|(n, v)| format!("  {n} + 1: {v}\n")).collect());
        section("Sizes in bytes:", b.sizes.iter().map(|(n, v)| format!("  {n}: {v}\n")).collect());
        if !constants.is_empty() {
            constants = format!("    .section .rodata\n{constants}");
        }
        Task { name, global: !g.is_static, prompt: p, enter, leave, constants, symbols }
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

fn hex_float(s: &str) -> Option<f64> {
    let (m, e) = s.split_once('p')?;
    let (i, f) = m.split_once('.').unwrap_or((m, ""));
    let digits = u64::from_str_radix(&format!("{i}{f}"), 16).ok()?;
    Some(digits as f64 * 2f64.powi(e.parse::<i32>().ok()? - 4 * f.len() as i32))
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

/// Ready-made addresses for the members of a variable, unless there are too many.
fn places(name: &str, t: &Ty, at: impl Fn(u64) -> String) -> Vec<String> {
    let m = members(t);
    if m.len() > 40 {
        return vec![];
    }
    let bits = |b: Option<(u32, u32)>| b.map_or(String::new(), |(s, w)| format!(" (bit-field: {w} bits from bit {s})"));
    m.into_iter().map(|(path, off, b)| format!("    {}: {name}{path}{}\n", at(off), bits(b))).collect()
}

/// Tokens as text, with the original lines and indentation.
/// Tokens as text, laid out as in the file. `first` is the number of the first token;
/// constant expressions are replaced by their values.
fn source(t: &[CTok], first: usize, folded: &[(usize, usize, String)]) -> String {
    let mut s = String::new();
    let mut line = 0;
    let mut i = 0;
    while let Some(tok) = t.get(i) {
        if i > 0 && tok.line != line {
            s.push('\n');
            s += &" ".repeat(tok.col as usize);
        } else if i > 0 && tok.space {
            s.push(' ');
        }
        line = tok.line;
        if let Some((_, end, value)) = folded.iter().find(|f| f.0 == first + i) {
            // Not `x--2` or `return32`.
            if value.starts_with('-') && s.ends_with('-') || s.ends_with(|c: char| c.is_alphanumeric()) {
                s.push(' ');
            }
            s += value;
            i = end - first;
            line = t[i - 1].line;
        } else {
            s += &tok.text;
            i += 1;
        }
    }
    s + "\n"
}
fn one_line(t: &[CTok]) -> String {
    t.iter().enumerate().map(|(i, t)| if i > 0 && (t.space || t.kind == Kind::Str) { format!(" {}", t.text) } else { t.text.to_string() }).collect()
}

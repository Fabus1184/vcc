//! The assembler: AT&T syntax in, object out. Parsing, directives, branch
//! relaxation and relocations live here; instruction encoding is in `insn`.
use crate::elf::*;
use std::collections::HashMap;

/// `add - sub + k`, optionally with a relocation modifier such as `@PLT`.
#[derive(Clone, Debug, Default)]
pub struct Expr {
    pub add: Option<String>,
    pub sub: Option<String>,
    pub k: i64,
    pub at: Option<String>,
}

impl Expr {
    pub fn num(k: i64) -> Self {
        Expr { k, ..Default::default() }
    }
    pub fn constant(&self) -> Option<i64> {
        (self.add.is_none() && self.sub.is_none()).then_some(self.k)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Class {
    Gp(u8),
    High,
    Xmm,
    St,
    Rip,
    Seg,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Reg {
    pub class: Class,
    pub num: u8,
}

#[derive(Clone, Debug, Default)]
pub struct Mem {
    pub seg: Option<u8>,
    pub disp: Expr,
    pub base: Option<Reg>,
    pub index: Option<Reg>,
    pub scale: u8,
}

#[derive(Clone, Debug)]
pub enum Op {
    Reg(Reg),
    Imm(Expr),
    Mem(Mem),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FixKind {
    /// Absolute value of 1, 2, 4 or 8 bytes; `signed` picks R_32S over R_32.
    Abs { size: u8, signed: bool },
    /// 32-bit PC-relative, with `trail` bytes between the field and the next instruction.
    Pc { trail: u8 },
    Plt,
}

struct Fix {
    off: usize,
    kind: FixKind,
    expr: Expr,
    line: usize,
}

enum Frag {
    Data(Vec<u8>, Vec<Fix>),
    Fill(u64, u8),
    Align { to: u64, fill: Option<u8>, max: u64 },
    /// `cc` is None for jmp.
    Jump { cc: Option<u8>, target: Expr, long: bool, line: usize },
}

struct Section {
    name: String,
    typ: u32,
    flags: u64,
    entsize: u64,
    align: u64,
    frags: Vec<Frag>,
}

#[derive(Default, Clone)]
struct Symbol {
    /// Section, fragment, offset in the fragment.
    at: Option<(usize, usize, u64)>,
    common: Option<(u64, u64)>,
    bind: Option<Bind>,
    typ: u8,
    size: Expr,
}

#[derive(Default)]
pub struct Asm {
    secs: Vec<Section>,
    cur: usize,
    stack: Vec<usize>,
    prev: usize,
    names: Vec<String>,
    syms: HashMap<String, Symbol>,
    equates: HashMap<String, Expr>,
    numeric: HashMap<u32, u32>,
    dots: usize,
    line: usize,
}

fn base64(text: &[u8]) -> Option<Vec<u8>> {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let digits = text.trim_ascii_end().split(|&c| c == b'=').next()?;
    let (mut out, mut bits, mut n) = (vec![], 0u32, 0);
    for d in digits {
        bits = bits << 6 | alphabet.iter().position(|a| a == d)? as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

/// Remove comments and split into statements, respecting quotes.
fn statements(text: &str) -> Vec<(usize, String)> {
    let b: Vec<char> = text.chars().collect();
    let (mut out, mut cur, mut line, mut i) = (vec![], String::new(), 1, 0);
    let mut flush = |cur: &mut String, line| {
        if !cur.trim().is_empty() {
            out.push((line, cur.trim().to_string()));
        }
        cur.clear();
    };
    while i < b.len() {
        match b[i] {
            '"' => {
                cur.push('"');
                i += 1;
                while i < b.len() && b[i] != '"' && b[i] != '\n' {
                    if b[i] == '\\' && i + 1 < b.len() {
                        cur.push(b[i]);
                        i += 1;
                    }
                    cur.push(b[i]);
                    i += 1;
                }
                if b.get(i) != Some(&'"') {
                    continue;
                }
                cur.push('"');
            }
            '\'' if i + 1 < b.len() && b[i + 1] != '\n' => {
                cur.extend(['\'', b[i + 1]]);
                i += 1;
                if b[i] == '\\' && i + 1 < b.len() {
                    i += 1;
                    cur.push(b[i]);
                }
                if b.get(i + 1) == Some(&'\'') {
                    i += 1;
                    cur.push('\'');
                }
            }
            '#' => {
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '/' if b.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < b.len() && !(b[i] == '*' && b.get(i + 1) == Some(&'/')) {
                    if b[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
                cur.push(' ');
                i += 1;
            }
            '\n' => {
                flush(&mut cur, line);
                line += 1;
            }
            ';' => flush(&mut cur, line),
            c => cur.push(c),
        }
        i += 1;
    }
    flush(&mut cur, line);
    out
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || "_.$".contains(c)
}

/// Split at top-level commas.
fn split_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth, mut quote) = (vec![], String::new(), 0, false);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' if quote => {
                cur.push(c);
                cur.extend(it.next());
                continue;
            }
            '"' => quote = !quote,
            '\'' if !quote => {
                cur.push(c);
                let n = it.next();
                cur.extend(n);
                if n == Some('\\') {
                    cur.extend(it.next());
                }
                cur.extend(it.next_if_eq(&'\''));
                continue;
            }
            '(' if !quote => depth += 1,
            ')' if !quote => depth -= 1,
            ',' if !quote && depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() || !out.is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn string_bytes(s: &str) -> Res<Vec<u8>> {
    let inner = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).ok_or(format!("expected a string, got `{s}'"))?;
    let b = inner.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        if b[i] != b'\\' || i + 1 == b.len() {
            out.push(b[i]);
            i += 1;
            continue;
        }
        i += 1;
        match b[i] {
            b'0'..=b'7' => {
                let (mut v, mut n) = (0u32, 0);
                while n < 3 && i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                    v = v * 8 + (b[i] - b'0') as u32;
                    i += 1;
                    n += 1;
                }
                out.push(v as u8);
                continue;
            }
            b'x' | b'X' => {
                let mut v = 0u32;
                i += 1;
                while let Some(d) = b.get(i).and_then(|&c| (c as char).to_digit(16)) {
                    v = v << 4 | d;
                    i += 1;
                }
                out.push(v as u8);
                continue;
            }
            c => out.push(escape(c)),
        }
        i += 1;
    }
    Ok(out)
}

fn escape(c: u8) -> u8 {
    match c {
        b'n' => 10,
        b't' => 9,
        b'r' => 13,
        b'b' => 8,
        b'f' => 12,
        b'v' => 11,
        b'a' => 7,
        c => c,
    }
}

pub fn register(name: &str) -> Option<Reg> {
    let r = |class, num| Some(Reg { class, num });
    const LEGACY: [&str; 8] = ["ax", "cx", "dx", "bx", "sp", "bp", "si", "di"];
    let pos = |n: &str| LEGACY.iter().position(|&x| x == n).map(|i| i as u8);
    if let Some(i) = ["al", "cl", "dl", "bl", "spl", "bpl", "sil", "dil"].iter().position(|&x| x == name) {
        return r(Class::Gp(1), i as u8);
    }
    if let Some(i) = ["ah", "ch", "dh", "bh"].iter().position(|&x| x == name) {
        return r(Class::High, i as u8 + 4);
    }
    if let Some(i) = ["es", "cs", "ss", "ds", "fs", "gs"].iter().position(|&x| x == name) {
        return r(Class::Seg, i as u8);
    }
    if name == "rip" {
        return r(Class::Rip, 5);
    }
    if let Some(i) = pos(name) {
        return r(Class::Gp(2), i);
    }
    if let Some(n) = name.strip_prefix("xmm") {
        return n.parse().ok().filter(|&n| n < 16).and_then(|n| r(Class::Xmm, n));
    }
    if let Some(i) = name.strip_prefix('e').and_then(pos) {
        return r(Class::Gp(4), i);
    }
    let rest = name.strip_prefix('r')?;
    if let Some(i) = pos(rest) {
        return r(Class::Gp(8), i);
    }
    let digits = rest.trim_end_matches(|c: char| !c.is_ascii_digit());
    let num = digits.parse().ok().filter(|n| (8..16).contains(n))?;
    let size = match &rest[digits.len()..] {
        "" => 8,
        "d" => 4,
        "w" => 2,
        "b" => 1,
        _ => return None,
    };
    r(Class::Gp(size), num)
}

/// Cursor over one operand.
struct Cur<'a> {
    s: &'a str,
    asm: &'a mut Asm,
}

impl Cur<'_> {
    fn ws(&mut self) {
        self.s = self.s.trim_start();
    }
    fn peek(&self) -> char {
        self.s.chars().next().unwrap_or('\0')
    }
    fn eat(&mut self, t: &str) -> bool {
        self.ws();
        match self.s.strip_prefix(t) {
            Some(r) => {
                self.s = r;
                true
            }
            None => false,
        }
    }
    fn word(&mut self) -> String {
        let n = self.s.find(|c| !ident_char(c)).unwrap_or(self.s.len());
        let w = self.s[..n].to_string();
        self.s = &self.s[n..];
        w
    }

    fn expr(&mut self, min: u8) -> Res<Expr> {
        let mut l = self.unary()?;
        loop {
            self.ws();
            let (op, prec) = match self.s.as_bytes() {
                [b'<', b'<', ..] => ("<<", 3),
                [b'>', b'>', ..] => (">>", 3),
                [b'*', ..] => ("*", 3),
                [b'/', ..] => ("/", 3),
                [b'%', ..] => ("%", 3),
                [b'|', ..] => ("|", 2),
                [b'&', ..] => ("&", 2),
                [b'^', ..] => ("^", 2),
                [b'+', ..] => ("+", 1),
                [b'-', ..] => ("-", 1),
                _ => return Ok(l),
            };
            if prec < min {
                return Ok(l);
            }
            self.s = &self.s[op.len()..];
            let r = self.expr(prec + 1)?;
            l = match (op, l.constant(), r.constant()) {
                ("+", ..) if !(l.add.is_some() && r.add.is_some() || l.sub.is_some() && r.sub.is_some()) => {
                    Expr { add: l.add.or(r.add), sub: l.sub.or(r.sub), k: l.k.wrapping_add(r.k), at: l.at.or(r.at) }
                }
                ("-", ..) if !(l.add.is_some() && r.sub.is_some() || l.sub.is_some() && r.add.is_some()) => {
                    Expr { add: l.add.or(r.sub), sub: l.sub.or(r.add), k: l.k.wrapping_sub(r.k), at: l.at }
                }
                (_, Some(a), Some(b)) => Expr::num(match op {
                    "*" => a.wrapping_mul(b),
                    "/" | "%" if b == 0 => return Err("division by zero".into()),
                    "/" => a.wrapping_div(b),
                    "%" => a.wrapping_rem(b),
                    "<<" => a.wrapping_shl(b as u32),
                    ">>" => ((a as u64).wrapping_shr(b as u32)) as i64,
                    "|" => a | b,
                    "&" => a & b,
                    _ => a ^ b,
                }),
                _ => return Err("expression is too complex".into()),
            };
        }
    }

    fn unary(&mut self) -> Res<Expr> {
        self.ws();
        let c = self.peek();
        if self.eat("-") {
            let e = self.unary()?;
            return Ok(Expr { add: e.sub, sub: e.add, k: e.k.wrapping_neg(), at: None });
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("~") {
            let v = self.unary()?.constant().ok_or("`~' needs a constant")?;
            return Ok(Expr::num(!v));
        }
        if self.eat("(") {
            let e = self.expr(0)?;
            return if self.eat(")") { Ok(e) } else { Err("missing `)'".into()) };
        }
        if self.eat("'") {
            let mut it = self.s.chars();
            let mut v = it.next().ok_or("empty character constant")?;
            if v == '\\' {
                v = escape(it.next().ok_or("empty character constant")? as u8) as char;
            }
            self.s = it.as_str().strip_prefix('\'').unwrap_or(it.as_str());
            return Ok(Expr::num(v as i64));
        }
        let w = self.word();
        if w.is_empty() {
            return Err(format!("expected an expression at `{}'", self.s));
        }
        if c.is_ascii_digit() {
            if let Some(n) = w.strip_suffix(['b', 'f']).and_then(|n| n.parse::<u32>().ok()) {
                if !w.starts_with("0b") {
                    let seen = self.asm.numeric.get(&n).copied().unwrap_or(0);
                    if w.ends_with('b') && seen == 0 {
                        return Err(format!("no label `{n}:' before this line"));
                    }
                    let k = if w.ends_with('b') { seen } else { seen + 1 };
                    return Ok(Expr { add: Some(format!(".L\u{1}{n}\u{1}{k}")), ..Default::default() });
                }
            }
            let l = w.to_lowercase();
            let v = match (l.strip_prefix("0x"), l.strip_prefix("0b")) {
                (Some(h), _) => u64::from_str_radix(h, 16),
                (_, Some(b)) => u64::from_str_radix(b, 2),
                _ if l.len() > 1 && l.starts_with('0') => u64::from_str_radix(&l, 8),
                _ => l.parse(),
            };
            return v.map(|v| Expr::num(v as i64)).map_err(|_| format!("bad number `{w}'"));
        }
        let name = if w == "." { self.asm.dot() } else { w };
        if let Some(e) = self.asm.equates.get(&name) {
            return Ok(e.clone());
        }
        let at = if self.eat("@") { Some(self.word().to_uppercase()) } else { None };
        Ok(Expr { add: Some(name), at, ..Default::default() })
    }

    fn reg(&mut self) -> Res<Reg> {
        self.ws();
        if !self.eat("%") {
            return Err(format!("expected a register at `{}'", self.s));
        }
        let w = self.word();
        if w == "st" {
            let n = self.s.strip_prefix('(').and_then(|r| r.split_once(')')).and_then(|(n, rest)| Some((n.trim().parse::<u8>().ok().filter(|&n| n < 8)?, rest)));
            if let Some((_, rest)) = n {
                self.s = rest;
            }
            return Ok(Reg { class: Class::St, num: n.map_or(0, |n| n.0) });
        }
        register(&w.to_lowercase()).ok_or(format!("bad register name `%{w}'"))
    }

    fn operand(&mut self) -> Res<Op> {
        if self.eat("$") {
            return Ok(Op::Imm(self.expr(0)?));
        }
        let mut m = Mem { scale: 1, ..Default::default() };
        self.ws();
        if self.peek() == '%' {
            let r = self.reg()?;
            if r.class != Class::Seg || !self.eat(":") {
                return Ok(Op::Reg(r));
            }
            m.seg = Some(r.num);
            self.ws();
        }
        let inner = self.s.strip_prefix('(').map(|r| r.trim_start());
        if !inner.is_some_and(|r| r.starts_with(['%', ','])) {
            m.disp = self.expr(0)?;
        }
        if self.eat("(") {
            self.ws();
            if self.peek() == '%' {
                m.base = Some(self.reg()?);
            }
            if self.eat(",") {
                self.ws();
                if self.peek() == '%' {
                    m.index = Some(self.reg()?);
                }
                if self.eat(",") {
                    let s = self.expr(0)?.constant();
                    m.scale = s.filter(|s| [1, 2, 4, 8].contains(s)).ok_or("scale factor must be 1, 2, 4 or 8")? as u8;
                }
            }
            if !self.eat(")") {
                return Err("missing `)' in memory operand".into());
            }
        }
        let bad = |r: &Reg, rip| !(r.class == Class::Gp(8) || rip && r.class == Class::Rip);
        if m.base.as_ref().is_some_and(|r| bad(r, true)) || m.index.as_ref().is_some_and(|r| bad(r, false) || r.num == 4) {
            return Err("base and index must be 64-bit registers, and %rsp cannot be an index".into());
        }
        if m.index.is_some() && m.base.is_some_and(|r| r.class == Class::Rip) {
            return Err("%rip-relative addresses cannot have an index".into());
        }
        Ok(Op::Mem(m))
    }

    fn end(&mut self) -> Res<()> {
        self.ws();
        if self.s.is_empty() { Ok(()) } else { Err(format!("junk at end of operand: `{}'", self.s)) }
    }
}

const NOPS: [&[u8]; 11] = [
    &[0x90],
    &[0x66, 0x90],
    &[0x0f, 0x1f, 0],
    &[0x0f, 0x1f, 0x40, 0],
    &[0x0f, 0x1f, 0x44, 0, 0],
    &[0x66, 0x0f, 0x1f, 0x44, 0, 0],
    &[0x0f, 0x1f, 0x80, 0, 0, 0, 0],
    &[0x0f, 0x1f, 0x84, 0, 0, 0, 0, 0],
    &[0x66, 0x0f, 0x1f, 0x84, 0, 0, 0, 0, 0],
    &[0x66, 0x2e, 0x0f, 0x1f, 0x84, 0, 0, 0, 0, 0],
    &[0x66, 0x66, 0x2e, 0x0f, 0x1f, 0x84, 0, 0, 0, 0, 0],
];

impl Asm {
    fn section(&mut self, name: &str, given: Option<(u64, u32, u64)>) {
        self.prev = self.cur;
        if let Some(i) = self.secs.iter().position(|s| s.name == name) {
            self.cur = i;
            return;
        }
        let is = |p: &str| name == p || name.strip_prefix(p).is_some_and(|r| r.starts_with('.'));
        let (flags, typ) = match name {
            _ if is(".text") => (ALLOC | EXEC, PROGBITS),
            _ if is(".data") => (ALLOC | WRITE, PROGBITS),
            _ if is(".bss") => (ALLOC | WRITE, NOBITS),
            _ if is(".rodata") => (ALLOC, PROGBITS),
            _ if is(".init_array") => (ALLOC | WRITE, 14),
            _ if is(".fini_array") => (ALLOC | WRITE, 15),
            _ => (0, PROGBITS),
        };
        let (flags, typ, entsize) = match given {
            Some((f, t, e)) => (f, if t == 0 { typ } else { t }, e),
            None => (flags, typ, 0),
        };
        self.secs.push(Section { name: name.into(), typ, flags, entsize, align: 1, frags: vec![] });
        self.cur = self.secs.len() - 1;
    }

    fn data(&mut self) -> (&mut Vec<u8>, &mut Vec<Fix>) {
        let frags = &mut self.secs[self.cur].frags;
        if !matches!(frags.last(), Some(Frag::Data(..))) {
            frags.push(Frag::Data(vec![], vec![]));
        }
        match frags.last_mut() {
            Some(Frag::Data(d, f)) => (d, f),
            _ => unreachable!(),
        }
    }

    pub fn bytes(&mut self, b: &[u8]) {
        self.data().0.extend(b);
    }

    /// Emit a field whose value is only known after layout.
    pub fn fix(&mut self, expr: &Expr, kind: FixKind) {
        let line = self.line;
        let (d, f) = self.data();
        f.push(Fix { off: d.len(), kind, expr: expr.clone(), line });
        let size = if let FixKind::Abs { size, .. } = kind { size } else { 4 };
        d.resize(d.len() + size as usize, 0);
    }

    pub fn jump(&mut self, cc: Option<u8>, target: Expr) {
        let line = self.line;
        self.secs[self.cur].frags.push(Frag::Jump { cc, target, long: false, line });
    }

    fn sym(&mut self, name: &str) -> &mut Symbol {
        if !self.syms.contains_key(name) {
            self.names.push(name.into());
        }
        self.syms.entry(name.into()).or_default()
    }

    fn define(&mut self, name: &str) -> Res<()> {
        self.data();
        let cur = self.cur;
        let frag = self.secs[cur].frags.len() - 1;
        let off = self.data().0.len() as u64;
        let s = self.sym(name);
        if s.at.is_some() || s.common.is_some() {
            return Err(format!("symbol `{name}' is already defined"));
        }
        s.at = Some((cur, frag, off));
        Ok(())
    }

    /// A label at the current position, for `.` in expressions.
    fn dot(&mut self) -> String {
        self.dots += 1;
        let name = format!(".L\u{1}dot{}", self.dots);
        self.define(&name).unwrap();
        name
    }

    fn parse<T>(&mut self, s: &str, f: impl FnOnce(&mut Cur) -> Res<T>) -> Res<T> {
        let mut c = Cur { s, asm: self };
        let v = f(&mut c)?;
        c.end()?;
        Ok(v)
    }

    fn statement(&mut self, mut s: &str) -> Res<()> {
        loop {
            let n = s.find(|c| !ident_char(c)).unwrap_or(s.len());
            let (word, rest) = (&s[..n], s[n..].trim_start());
            if n > 0 && rest.starts_with(':') {
                match word.parse::<u32>() {
                    Ok(num) => {
                        let k = self.numeric.entry(num).or_insert(0);
                        *k += 1;
                        let name = format!(".L\u{1}{num}\u{1}{k}");
                        self.define(&name)?;
                    }
                    Err(_) => self.define(word)?,
                }
                s = rest[1..].trim_start();
                if s.is_empty() {
                    return Ok(());
                }
                continue;
            }
            if n > 0 && rest.starts_with('=') {
                let e = self.parse(&rest[1..], |c| c.expr(0))?;
                self.equates.insert(word.into(), e);
                return Ok(());
            }
            if n == 0 {
                return Err("expected an instruction, label or directive".into());
            }
            if word.starts_with('.') {
                return self.directive(word, rest);
            }
            let mn = word.to_lowercase();
            if let Some(p) = crate::insn::prefix(&mn) {
                self.bytes(&[p]);
                s = rest.trim_start_matches(',').trim_start();
                if s.is_empty() {
                    return Ok(());
                }
                continue;
            }
            if self.secs[self.cur].typ == NOBITS {
                return Err("instructions cannot go in a nobits section".into());
            }
            let mut star = false;
            let mut ops = vec![];
            for a in split_args(rest) {
                let a = match a.strip_prefix('*') {
                    Some(r) => {
                        star = true;
                        r.to_string()
                    }
                    None => a,
                };
                ops.push(self.parse(&a, |c| c.operand())?);
            }
            return crate::insn::encode(self, &mn, &ops, star);
        }
    }

    fn directive(&mut self, name: &str, rest: &str) -> Res<()> {
        let args = split_args(rest);
        let arg = |i: usize| args.get(i).map(|s| s.as_str()).unwrap_or("");
        let number = |a: &mut Asm, i: usize, default: i64| -> Res<i64> {
            match arg(i) {
                "" => Ok(default),
                s => a.parse(s, |c| c.expr(0))?.constant().ok_or(format!("`{s}' is not a constant")),
            }
        };
        match name {
            ".text" | ".data" | ".bss" => self.section(name, None),
            ".section" | ".pushsection" => {
                if name == ".pushsection" {
                    self.stack.push(self.cur);
                }
                let unquote = |s: &str| s.trim_matches('"').to_string();
                let given = if args.len() > 1 {
                    let mut flags = 0;
                    for c in unquote(arg(1)).chars() {
                        flags |= match c {
                            'a' => ALLOC,
                            'w' => WRITE,
                            'x' => EXEC,
                            'M' => 0x10,
                            'S' => 0x20,
                            'T' => TLS,
                            _ => return Err(format!("unsupported section flag `{c}'")),
                        };
                    }
                    let typ = match arg(2).trim_start_matches(['@', '%']) {
                        "" => 0,
                        "progbits" => PROGBITS,
                        "nobits" => NOBITS,
                        "note" => 7,
                        "init_array" => 14,
                        "fini_array" => 15,
                        t => return Err(format!("unsupported section type `{t}'")),
                    };
                    Some((flags, typ, number(self, 3, 0)? as u64))
                } else {
                    None
                };
                self.section(&unquote(arg(0)), given);
            }
            ".popsection" => self.cur = self.stack.pop().ok_or(".popsection without .pushsection")?,
            ".previous" => std::mem::swap(&mut self.cur, &mut self.prev),
            ".globl" | ".global" | ".weak" | ".local" => {
                for a in &args {
                    self.sym(a).bind = Some(match name {
                        ".weak" => Bind::Weak,
                        ".local" => Bind::Local,
                        _ => Bind::Global,
                    });
                }
            }
            ".type" => {
                let typ = match arg(1).trim_start_matches(['@', '%']).trim_matches('"').to_uppercase().trim_start_matches("STT_") {
                    "FUNCTION" | "FUNC" => FUNC,
                    "OBJECT" => OBJECT,
                    "NOTYPE" => NOTYPE,
                    t => return Err(format!("unsupported symbol type `{t}'")),
                };
                self.sym(arg(0)).typ = typ;
            }
            ".size" => {
                let e = self.parse(arg(1), |c| c.expr(0))?;
                self.sym(arg(0)).size = e;
            }
            ".comm" | ".lcomm" => {
                let size = number(self, 1, 0)?.max(0) as u64;
                let default = if size >= 16 { 16 } else { size.max(1).next_power_of_two() };
                let align = number(self, 2, default as i64)?.max(1) as u64;
                let s = self.sym(arg(0));
                if s.at.is_some() || s.common.is_some() {
                    return Err(format!("symbol `{}' is already defined", arg(0)));
                }
                if name == ".lcomm" {
                    s.bind = Some(Bind::Local);
                }
                s.common = Some((size, align));
                s.typ = OBJECT;
                if s.bind == Some(Bind::Local) {
                    self.allocate_common(arg(0));
                }
            }
            ".align" | ".balign" | ".p2align" => {
                let n = number(self, 0, 0)?;
                let to = if name == ".p2align" { 1u64.checked_shl(n as u32) } else { Some(n.max(1) as u64) };
                let to = to.filter(|t| t.is_power_of_two() && *t <= 1 << 16).ok_or("alignment is not a small power of 2")?;
                let fill = if arg(1).is_empty() { None } else { Some(number(self, 1, 0)? as u8) };
                let max = number(self, 2, i64::MAX)? as u64;
                let s = &mut self.secs[self.cur];
                s.align = s.align.max(to);
                s.frags.push(Frag::Align { to, fill, max });
            }
            ".string" | ".asciz" | ".ascii" => {
                if args.is_empty() {
                    return Err(format!("{name} needs a string"));
                }
                for a in &args {
                    let mut b = string_bytes(a)?;
                    if name != ".ascii" {
                        b.push(0);
                    }
                    self.bytes(&b);
                }
            }
            ".base64" => {
                for a in &args {
                    let b = base64(&string_bytes(a)?).ok_or("bad base64")?;
                    self.bytes(&b);
                }
            }
            ".byte" | ".word" | ".value" | ".short" | ".hword" | ".2byte" | ".long" | ".int" | ".4byte" | ".quad" | ".8byte" => {
                let size = match name {
                    ".byte" => 1,
                    ".long" | ".int" | ".4byte" => 4,
                    ".quad" | ".8byte" => 8,
                    _ => 2,
                };
                for a in &args {
                    let e = self.parse(a, |c| c.expr(0))?;
                    match e.constant() {
                        Some(k) => {
                            if size < 8 && !(-(1i64 << (size * 8 - 1))..1i64 << (size * 8)).contains(&k) {
                                return Err(format!("value {k} does not fit in {size} byte(s)"));
                            }
                            self.bytes(&k.to_le_bytes()[..size as usize])
                        }
                        None => self.fix(&e, FixKind::Abs { size, signed: false }),
                    }
                }
            }
            ".float" | ".single" | ".double" => {
                for a in &args {
                    let v: f64 = a.parse().map_err(|_| format!("bad floating point number `{a}'"))?;
                    if name == ".double" {
                        self.bytes(&v.to_le_bytes());
                    } else {
                        self.bytes(&a.parse::<f32>().unwrap().to_le_bytes());
                    }
                }
            }
            ".zero" | ".skip" | ".space" => {
                let (n, fill) = (number(self, 0, 0)?, number(self, 1, 0)?);
                if n < 0 {
                    return Err("negative size".into());
                }
                self.secs[self.cur].frags.push(Frag::Fill(n as u64, fill as u8));
            }
            ".fill" => {
                let (n, size, v) = (number(self, 0, 0)?, number(self, 1, 1)?, number(self, 2, 0)?);
                for _ in 0..n {
                    let mut b = v.to_le_bytes().to_vec();
                    b[4..].fill(0);
                    self.bytes(&b[..size.clamp(0, 8) as usize]);
                }
            }
            ".set" | ".equ" => {
                let e = self.parse(arg(1), |c| c.expr(0))?;
                self.equates.insert(arg(0).into(), e);
            }
            ".file" | ".ident" | ".loc" | ".att_syntax" | ".hidden" | ".protected" | ".internal" | ".addrsig" | ".addrsig_sym" | ".code64" | ".end" => {}
            _ if name.starts_with(".cfi_") => {}
            ".intel_syntax" => return Err("Intel syntax is not supported, write AT&T syntax".into()),
            _ => return Err(format!("unknown directive `{name}'")),
        }
        Ok(())
    }

    fn external(&self, name: &str) -> bool {
        self.syms.get(name).is_none_or(|s| s.at.is_none() || matches!(s.bind, Some(Bind::Global | Bind::Weak)))
    }

    /// `.set a, b` may come after uses of `a`, which then is another name for the place of `b`.
    fn resolve_aliases(&mut self) {
        for _ in 0..self.equates.len() {
            let mut found = vec![];
            for (name, e) in &self.equates {
                let Expr { add: Some(to), sub: None, k, at: None } = e else { continue };
                let unset = self.syms.get(name).is_none_or(|s| s.at.is_none());
                if let (true, Some((sec, frag, off))) = (unset, self.syms.get(to).and_then(|s| s.at)) {
                    found.push((name.clone(), (sec, frag, off.wrapping_add_signed(*k))));
                }
            }
            if found.is_empty() {
                return;
            }
            for (name, at) in found {
                self.sym(&name).at = Some(at);
            }
        }
    }

    /// Start offset of every fragment of every section, plus the total size at the end.
    fn layout(&self) -> Vec<Vec<u64>> {
        let sizes = |s: &Section| {
            let (mut off, mut out) = (0u64, vec![]);
            for f in &s.frags {
                out.push(off);
                off += match f {
                    Frag::Data(d, _) => d.len() as u64,
                    Frag::Fill(n, _) => *n,
                    Frag::Align { to, max, .. } => Some(off.next_multiple_of(*to) - off).filter(|n| n <= max).unwrap_or(0),
                    Frag::Jump { long: false, .. } => 2,
                    Frag::Jump { cc: None, .. } => 5,
                    Frag::Jump { .. } => 6,
                };
            }
            out.push(off);
            out
        };
        self.secs.iter().map(sizes).collect()
    }

    /// Give a local common symbol its place in .bss.
    fn allocate_common(&mut self, name: &str) {
        let Some((size, align)) = self.syms.get_mut(name).and_then(|s| s.common.take()) else { return };
        let (cur, prev) = (self.cur, self.prev);
        self.section(".bss", None);
        let bss = &mut self.secs[self.cur];
        bss.align = bss.align.max(align);
        bss.frags.push(Frag::Align { to: align, fill: None, max: u64::MAX });
        self.define(name).unwrap();
        self.secs[self.cur].frags.push(Frag::Fill(size, 0));
        self.sym(name).size = Expr::num(size as i64);
        (self.cur, self.prev) = (cur, prev);
    }

    fn finish(mut self, name: &str) -> Result<Obj, Vec<(usize, String)>> {
        for n in self.names.clone() {
            if self.syms[&n].bind == Some(Bind::Local) {
                self.allocate_common(&n);
            }
        }
        self.resolve_aliases();
        // Branches start short and grow until every one of them reaches.
        let layout = loop {
            let layout = self.layout();
            let mut grow = vec![];
            for (si, s) in self.secs.iter().enumerate() {
                for (fi, f) in s.frags.iter().enumerate() {
                    if let Frag::Jump { target, long: false, .. } = f {
                        let reach = target.add.as_ref().filter(|t| target.sub.is_none() && !self.external(t)).and_then(|t| {
                            let (ts, tf, to) = self.syms[t].at?;
                            let d = (layout[ts][tf] + to) as i64 + target.k - (layout[si][fi] as i64 + 2);
                            (ts == si && i8::try_from(d).is_ok()).then_some(())
                        });
                        if reach.is_none() {
                            grow.push((si, fi));
                        }
                    }
                }
            }
            if grow.is_empty() {
                break layout;
            }
            for (si, fi) in grow {
                if let Frag::Jump { long, .. } = &mut self.secs[si].frags[fi] {
                    *long = true;
                }
            }
        };

        let mut obj = Obj { name: name.into(), secs: vec![], syms: vec![] };
        let mut index: HashMap<String, usize> = HashMap::new();
        for i in 0..self.secs.len() {
            obj.syms.push(Sym { name: String::new(), place: Place::Sec(i), value: 0, size: 0, bind: Bind::Local, typ: SECTION });
        }
        let addr = |name: &str| self.syms.get(name).and_then(|s| s.at).map(|(s, f, o)| (s, (layout[s][f] + o) as i64));
        let mut errors = vec![];
        for name in &self.names {
            let s = &self.syms[name];
            if name.starts_with(".L") {
                continue;
            }
            let (place, value) = match (addr(name), s.common) {
                (Some((sec, v)), _) => (Place::Sec(sec), v as u64),
                (_, Some((_, align))) => (Place::Common, align),
                _ if s.bind.is_none() => continue,
                _ => (Place::Undef, 0),
            };
            let size = match (s.common, &s.size.add, &s.size.sub) {
                (Some((size, _)), ..) => size,
                (_, Some(a), Some(b)) => addr(a).zip(addr(b)).map(|(a, b)| a.1 - b.1).unwrap_or(0) as u64,
                _ => s.size.k as u64,
            };
            let bind = s.bind.unwrap_or(if s.common.is_some() { Bind::Global } else { Bind::Local });
            index.insert(name.clone(), obj.syms.len());
            obj.syms.push(Sym { name: name.clone(), place, value, size, bind, typ: s.typ });
        }
        for (e, v) in &self.equates {
            if let (Some(k), Some(s)) = (v.constant(), self.syms.get(e)) {
                index.insert(e.clone(), obj.syms.len());
                obj.syms.push(Sym { name: e.clone(), place: Place::Abs, value: k as u64, size: 0, bind: s.bind.unwrap_or(Bind::Local), typ: s.typ });
            }
        }

        for (si, s) in self.secs.iter().enumerate() {
            let size = *layout[si].last().unwrap();
            let mut data: Vec<u8> = vec![];
            let mut relocs = vec![];
            let mut apply = |data: &mut Vec<u8>, at: usize, kind: FixKind, e: &Expr, line: usize| {
                let mut run = || -> Res<()> {
                    let place = at as i64;
                    let (size, adj) = match kind {
                        FixKind::Abs { size, .. } => (size, 0),
                        FixKind::Pc { trail } => (4, 4 + trail as i64),
                        FixKind::Plt => (4, 4),
                    };
                    let pcrel = !matches!(kind, FixKind::Abs { .. });
                    let mut write = |v: i64| -> Res<()> {
                        let bits = size as u32 * 8;
                        if bits < 64 && !(-(1i64 << (bits - 1))..1i64 << (bits - pcrel as u32)).contains(&v) {
                            return Err(format!("value {v} does not fit in {size} byte(s)"));
                        }
                        data[at..at + size as usize].copy_from_slice(&v.to_le_bytes()[..size as usize]);
                        Ok(())
                    };
                    let abs_type = match kind {
                        FixKind::Abs { size: 8, .. } => R_64,
                        FixKind::Abs { size: 4, signed: true } => R_32S,
                        FixKind::Abs { size: 4, .. } => R_32,
                        FixKind::Abs { size: 2, .. } => R_16,
                        FixKind::Abs { .. } => R_8,
                        FixKind::Pc { .. } => R_PC32,
                        FixKind::Plt => R_PLT32,
                    };
                    let (typ, sym, add) = match (&e.add, &e.sub) {
                        (None, None) => return write(e.k),
                        (Some(a), Some(b)) => {
                            let (bs, bo) = addr(b).ok_or(format!("undefined symbol `{b}' in a difference"))?;
                            if let Some((_, ao)) = addr(a).filter(|x| x.0 == bs) {
                                return write(ao - bo + e.k);
                            }
                            if bs != si || pcrel || size < 4 {
                                return Err(format!("cannot express `{a} - {b}'"));
                            }
                            (if size == 8 { R_PC64 } else { R_PC32 }, a, e.k + place - bo)
                        }
                        (Some(a), None) => {
                            if pcrel && e.at.as_deref() != Some("GOTPCREL") && !self.external(a) {
                                if let Some((_, ao)) = addr(a).filter(|x| x.0 == si) {
                                    return write(ao + e.k - place - adj);
                                }
                            }
                            let typ = match e.at.as_deref() {
                                None => abs_type,
                                Some("PLT") if pcrel => R_PLT32,
                                Some("GOTPCREL") if pcrel => R_GOTPCREL,
                                Some(m) => return Err(format!("unsupported relocation `@{m}' here")),
                            };
                            (typ, a, e.k - adj)
                        }
                        _ => return Err("cannot negate a symbol".into()),
                    };
                    // Local symbols become section + offset, except where the symbol itself matters.
                    let (sym, add) = match addr(sym) {
                        // Linkers move the contents of mergeable sections around, so an
                        // offset is only safe there relative to a symbol.
                        Some((ts, to)) if !self.external(sym) && self.secs[ts].flags & 0x10 != 0 && add != 0 => {
                            let i = *index.entry(sym.clone()).or_insert_with(|| {
                                let name = sym.replace('\u{1}', "_");
                                obj.syms.push(Sym { name, place: Place::Sec(ts), value: to as u64, size: 0, bind: Bind::Local, typ: NOTYPE });
                                obj.syms.len() - 1
                            });
                            (i, add)
                        }
                        Some((ts, to)) if !self.external(sym) && typ != R_GOTPCREL => (ts, add + to),
                        _ => {
                            if sym.starts_with(".L") {
                                let shown = sym.split('\u{1}').nth(1).map(|n| format!("{n}f")).unwrap_or(sym.clone());
                                return Err(format!("undefined local label `{shown}'"));
                            }
                            let i = *index.entry(sym.clone()).or_insert_with(|| {
                                obj.syms.push(Sym { name: sym.clone(), place: Place::Undef, value: 0, size: 0, bind: Bind::Global, typ: NOTYPE });
                                obj.syms.len() - 1
                            });
                            (i, add)
                        }
                    };
                    relocs.push(Reloc { off: at as u64, typ, sym, add });
                    Ok(())
                };
                if let Err(e) = run() {
                    errors.push((line, e));
                }
            };
            if s.typ != NOBITS {
                for (fi, f) in s.frags.iter().enumerate() {
                    let start = data.len();
                    match f {
                        Frag::Data(d, fixes) => {
                            data.extend(d);
                            for x in fixes {
                                apply(&mut data, start + x.off, x.kind, &x.expr, x.line);
                            }
                        }
                        Frag::Fill(n, b) => data.resize(start + *n as usize, *b),
                        Frag::Align { fill, .. } => {
                            let mut n = (layout[si][fi + 1] - layout[si][fi]) as usize;
                            if fill.is_some() || s.flags & EXEC == 0 {
                                data.resize(start + n, fill.unwrap_or(0));
                            } else {
                                while n > 0 {
                                    let k = n.min(NOPS.len());
                                    data.extend(NOPS[k - 1]);
                                    n -= k;
                                }
                            }
                        }
                        Frag::Jump { cc, target, long, line } => {
                            match (cc, long) {
                                (None, false) => data.extend([0xeb, 0]),
                                (Some(c), false) => data.extend([0x70 | c, 0]),
                                (None, true) => data.extend([0xe9, 0, 0, 0, 0]),
                                (Some(c), true) => data.extend([0x0f, 0x80 | c, 0, 0, 0, 0]),
                            }
                            if *long {
                                let at = data.len() - 4;
                                apply(&mut data, at, FixKind::Plt, target, *line);
                            } else {
                                let to = addr(target.add.as_ref().unwrap()).unwrap().1 + target.k;
                                *data.last_mut().unwrap() = (to - data.len() as i64) as u8;
                            }
                        }
                    }
                }
            } else if s.frags.iter().any(|f| matches!(f, Frag::Data(d, x) if !x.is_empty() || d.iter().any(|&b| b != 0))) {
                errors.push((0, format!("section `{}' cannot hold initialised data", s.name)));
            }
            obj.secs.push(Sec { name: s.name.clone(), typ: s.typ, flags: s.flags, align: s.align, entsize: s.entsize, data, size, relocs });
        }
        if errors.is_empty() { Ok(obj) } else { Err(errors) }
    }
}

/// Assemble a file. Errors come back one per line, as `name:line: Error: ...`.
pub fn assemble(name: &str, text: &str) -> Res<Obj> {
    let mut a = Asm::default();
    for s in [".text", ".data", ".bss"] {
        a.section(s, None);
    }
    (a.cur, a.prev) = (0, 0);
    let stmts = statements(text);
    let mut errors = vec![];
    for (line, s) in &stmts {
        a.line = *line;
        if let Err(e) = a.statement(s) {
            errors.push((*line, e));
        }
    }
    if errors.is_empty() {
        match a.finish(name) {
            Ok(o) => return Ok(o),
            Err(e) => errors = e,
        }
    }
    let show = |(line, e): &(usize, String)| {
        let src: Vec<&str> = stmts.iter().filter(|s| s.0 == *line).map(|s| s.1.as_str()).collect();
        format!("{name}:{line}: Error: {e}: {}", src.join("; "))
    };
    Err(errors.iter().take(40).map(show).collect::<Vec<_>>().join("\n"))
}

/// Make every label private to one function: `.L5` becomes `.Lmain.5`.
/// The function's own name and numeric labels stay.
pub fn relabel(text: &str, function: &str) -> String {
    let c: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    // Pieces of text; the flag marks words outside strings and comments.
    let mut pieces: Vec<(String, bool)> = vec![];
    let mut i = 0;
    while i < c.len() {
        let start = i;
        if word(c[i]) {
            while i < c.len() && word(c[i]) {
                i += 1;
            }
            pieces.push((c[start..i].iter().collect(), true));
            continue;
        }
        match c[i] {
            '"' => {
                i += 1;
                while i < c.len() && c[i] != '"' && c[i] != '\n' {
                    i += if c[i] == '\\' { 2 } else { 1 };
                }
                i += 1;
            }
            '#' => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if c.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < c.len() && !(c[i - 1] == '*' && c[i] == '/' && i > start + 2) {
                    i += 1;
                }
                i += 1;
            }
            // Registers and character constants are not labels.
            '%' | '\'' => {
                i += 1;
                while i < c.len() && word(c[i]) {
                    i += 1;
                }
            }
            _ => i += 1,
        }
        i = i.min(c.len());
        pieces.push((c[start..i].iter().collect(), false));
    }
    let labels: std::collections::HashSet<String> = (0..pieces.len())
        .filter(|&i| pieces[i].1 && pieces[i].0 != function && !pieces[i].0.starts_with(|c: char| c.is_ascii_digit()))
        .filter(|&i| pieces[i + 1..].iter().find(|p| !p.0.trim().is_empty() || p.0 == "\n").is_some_and(|p| p.0 == ":"))
        .map(|i| pieces[i].0.clone())
        .collect();
    let rename = |(p, is_word): &(String, bool)| if *is_word && labels.contains(p) { format!(".L{function}.{}", p.trim_start_matches(".L")) } else { p.clone() };
    pieces.iter().map(rename).collect()
}

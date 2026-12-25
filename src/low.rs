//! Low-level C, the text the model reads: numbers and addresses only. Struct members, elements
//! of arrays of structs and bit-fields are loads and stores at byte offsets. It is still real C.
use crate::types::*;

// How tightly an expression holds together. Binary operators are BINARY + their level.
pub const COMMA: u8 = 0;
pub const ASSIGN: u8 = 1;
pub const COND: u8 = 2;
pub const BINARY: u8 = 3;
pub const ADD: u8 = 11;
pub const MUL: u8 = 12;
pub const UNARY: u8 = 13;
pub const POST: u8 = 14;

pub type Text = (String, u8);

#[derive(Clone)]
pub enum Low {
    Text(String, u8),
    /// A pointer, or the object at that address.
    Addr(Addr),
}

#[derive(Clone)]
pub struct Addr {
    pub base: Text,
    /// What `base` points to, if that is a number or a pointer; else it counts in bytes.
    pub elem: Option<String>,
    pub size: i64,
    /// `base` is a variable and this is its address.
    pub var: bool,
    /// `base` is an array.
    pub array: bool,
    /// Index, whether it has 64 bits, bytes per step.
    pub terms: Vec<(Text, bool, i64)>,
    pub off: i64,
    /// Names of the members that `off` leads to.
    pub note: String,
}

pub fn paren((s, p): &Text, min: u8) -> String {
    if *p < min { format!("({s})") } else { s.clone() }
}

fn star(t: &str) -> String {
    if t.ends_with('*') { format!("{t}*") } else { format!("{t} *") }
}

/// The type of a number or pointer; structs behind pointers are just bytes.
pub fn scalar(t: &Ty) -> Option<String> {
    let v = if t.vol { "volatile " } else { "" };
    Some(match &*t.k {
        K::Bool => format!("{v}_Bool"),
        K::Int { name, .. } => format!("{v}{name}"),
        K::Float(4) => format!("{v}float"),
        K::Float(8) => format!("{v}double"),
        K::Float(_) => format!("{v}long double"),
        K::Ptr(p) => star(&scalar(p).unwrap_or("void".into())),
        _ => return None,
    })
}

/// Innermost element and their number.
fn flat(t: &Ty) -> (&Ty, Option<u64>) {
    match &*t.k {
        K::Array(e, n) => {
            let (e, m) = flat(e);
            (e, n.and_then(|n| Some(n * m?)))
        }
        _ => (t, Some(1)),
    }
}

/// The declaration of a variable.
pub fn variable(name: &str, t: &Ty) -> String {
    let join = |t: String| if t.ends_with('*') { t + name } else { format!("{t} {name}") };
    if let Some(s) = scalar(t) {
        return join(s);
    }
    let (e, n) = flat(t);
    let (e, n) = match scalar(e) {
        Some(s) => (s, n),
        None => ("char".into(), t.size()),
    };
    format!("{}[{}]", join(e), n.map_or(String::new(), |n| n.to_string()))
}

/// A type as it is passed and returned.
pub fn passed(t: &Ty) -> String {
    match &*t.k {
        K::Rec(r) => r.name.clone(),
        _ => scalar(t).unwrap_or("void".into()),
    }
}

/// A function, or with `(*)` as the name the type of a pointer to one.
pub fn signature(f: &Func, name: &str, named: bool) -> String {
    let join = |t: String, n: &str| if n.is_empty() || t.ends_with('*') { t + n } else { format!("{t} {n}") };
    let mut p: Vec<String> = f.params.iter().map(|(n, t)| join(passed(t), n.as_deref().filter(|_| named).unwrap_or(""))).collect();
    if f.variadic {
        p.push("...".into());
    }
    let p = if p.is_empty() && f.proto { "void".into() } else { p.join(", ") };
    format!("{}({p})", join(passed(&f.ret), name))
}

impl Addr {
    /// Something that holds an address of a `t`.
    pub fn new(base: Text, t: &Ty) -> Addr {
        let elem = scalar(t);
        let size = if elem.is_some() { t.size().unwrap_or(1) as i64 } else { 1 };
        Addr { base, elem, size, var: false, array: false, terms: vec![], off: 0, note: String::new() }
    }
    /// The place of a variable.
    pub fn variable(name: &str, t: &Ty) -> Addr {
        Addr { var: scalar(t).is_some(), array: matches!(*t.k, K::Array(..)), ..Addr::new((name.into(), POST), flat(t).0) }
    }
    pub fn plus(&self, off: u64) -> Addr {
        Addr { off: self.off + off as i64, ..self.clone() }
    }
    fn start(&self) -> Text {
        if self.var { (format!("&{}", self.base.0), UNARY) } else { self.base.clone() }
    }
    /// Can this be counted in elements?
    fn natural(&self) -> bool {
        self.elem.is_some() && self.off % self.size == 0 && self.terms.iter().all(|t| t.2.abs() == self.size)
    }
    fn plain(&self) -> bool {
        self.terms.is_empty() && self.off == 0
    }
    /// What the pointer from `pointer` points to; None for void.
    pub fn points_to(&self) -> Option<&str> {
        self.elem.as_deref().filter(|_| self.natural() || self.size == 1)
    }

    pub fn pointer(&self) -> Text {
        if self.plain() {
            return self.start();
        }
        let natural = self.natural();
        let mut s = paren(&self.start(), UNARY);
        if !natural && self.size > 1 {
            s = format!("(void *){s}");
        }
        for (i, wide, scale) in &self.terms {
            s += if *scale < 0 { " - " } else { " + " };
            s += &match scale.abs() {
                n if n == 1 || natural => paren(i, MUL),
                n if *wide => format!("{} * {n}", paren(i, MUL)),
                n => format!("(long){} * {n}", paren(i, UNARY)),
            };
        }
        if self.off != 0 {
            s += &format!(" {} {}", if self.off < 0 { '-' } else { '+' }, self.off.unsigned_abs() / if natural { self.size as u64 } else { 1 });
            if !self.note.is_empty() {
                s += &format!("/*{}*/", self.note);
            }
        }
        (s, ADD)
    }

    /// The object there, of scalar type `t`.
    pub fn object(&self, t: &str) -> Text {
        let same = self.elem.as_deref() == Some(t);
        if same && self.plain() && !self.array {
            return if self.var { self.base.clone() } else { (format!("*{}", paren(&self.base, UNARY)), UNARY) };
        }
        if same && self.natural() && self.note.is_empty() {
            let base = paren(&self.start(), POST);
            match &self.terms[..] {
                [] => return (format!("{base}[{}]", self.off / self.size), POST),
                [(i, _, 1..)] if self.off == 0 => return (format!("{base}[{}]", i.0), POST),
                _ => return (format!("*({})", self.pointer().0), UNARY),
            }
        }
        (format!("*({}){}", star(t), paren(&self.pointer(), UNARY)), UNARY)
    }
}

/// An integer constant.
pub fn number(v: i64, t: &Ty) -> Text {
    let long = if t.size() == Some(8) { "l" } else { "" };
    let s = match (t.size(), t.is_signed()) {
        (Some(4), true) if v == i32::MIN as i64 => "(int)0x80000000".into(),
        (Some(8), true) if v == i64::MIN => "(long)0x8000000000000000".into(),
        (Some(4 | 8), false) => format!("{}u{long}", v as u64),
        _ => format!("{v}{long}"),
    };
    let p = if s.starts_with(['-', '(']) { UNARY } else { POST };
    (s, p)
}

/// One number as it stands in the source.
pub fn is_literal(s: &str) -> bool {
    let d = s.strip_prefix('-').unwrap_or(s);
    d.starts_with(|c: char| c.is_ascii_digit() || c == '.') && d.chars().all(|c| c.is_ascii_alphanumeric() || ".+-".contains(c))
}

/// `a op b`, with more parentheses than C needs where people get C wrong.
pub fn binary(op: &str, level: u8, a: &Text, b: &Text) -> Text {
    let p = BINARY + level;
    let bitwise = |p: u8| matches!(p - BINARY, 2..=4 | 7);
    let side = |t: &Text, min: u8| {
        let mixed = (BINARY..=MUL).contains(&t.1) && t.1 != p && (bitwise(p) || bitwise(t.1) || p == BINARY);
        if mixed { format!("({})", t.0) } else { paren(t, min) }
    };
    (format!("{} {op} {}", side(a, p), side(b, p + 1)), p)
}

/// Can this be written twice? Assignments and calls cannot.
pub fn pure(s: &str) -> bool {
    let c = s.as_bytes();
    let at = |i: usize| c.get(i).copied().unwrap_or(b' ');
    !s.contains("++") && !s.contains("--") && !s.contains("(*)") && !s.contains("({") && !(1..c.len()).any(|i| match c[i] {
        b'=' => !(b"=!".contains(&c[i - 1]) || at(i + 1) == b'=' || b"<>".contains(&c[i - 1]) && (i < 2 || c[i - 2] != c[i - 1])),
        b'(' => c[i - 1].is_ascii_alphanumeric() || c[i - 1] == b'_',
        _ => false,
    })
}

/// Does `word` occur in `s` as a word of its own?
pub fn mentions(s: &str, word: &str) -> bool {
    let part = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.');
    s.match_indices(word).any(|(i, _)| {
        let before = s[..i].chars().next_back();
        !part(before) && !(before == Some('-') && !word.starts_with('-') && word.starts_with(|c: char| c.is_ascii_digit())) && !part(s[i + word.len()..].chars().next())
    })
}

// Where the text for a C compiler and that for the model differ, both are in it.
const C: char = '\u{1}';
const MODEL: char = '\u{2}';
const END: char = '\u{3}';

pub fn both(c: &str, model: &str) -> String {
    format!("{C}{c}{MODEL}{model}{END}")
}

pub fn pick(s: &str, model: bool) -> String {
    let (mut out, mut open) = (String::new(), vec![]);
    for c in s.chars() {
        match c {
            C => open.push(false),
            MODEL => *open.last_mut().unwrap() = true,
            END => drop(open.pop()),
            _ if open.iter().all(|&m| m == model) => out.push(c),
            _ => {}
        }
    }
    out
}

/// Where the arguments of a call begin: after the parenthesis that its last one closes.
pub fn arguments(call: &str) -> usize {
    let (mut depth, mut quote, mut start, mut skip) = (0, None, 0, false);
    for (i, c) in call.char_indices() {
        match (c, quote) {
            _ if skip => skip = false,
            ('\\', Some(_)) => skip = true,
            (_, Some(q)) => quote = if c == q { None } else { quote },
            ('"' | '\'', _) => quote = Some(c),
            ('(', _) => {
                if depth == 0 {
                    start = i + 1;
                }
                depth += 1;
            }
            (')', _) => depth -= 1,
            _ => {}
        }
    }
    start
}

pub fn uncommented(s: &str) -> String {
    let mut parts = s.split("/*");
    let first = parts.next().unwrap_or("").to_string();
    first + &parts.map(|p| p.split_once("*/").map_or(p, |p| p.1)).collect::<String>()
}

/// Give loads through loaded pointers names, and list their instructions: the model miscounts them.
pub fn chains(s: &str) -> (String, Vec<String>) {
    // The program's own names come first.
    if ["load", "place"].iter().any(|w| s.split(|c: char| !c.is_alphanumeric() && c != '_').any(|x| x.strip_prefix(w).is_some_and(|n| n.parse::<u32>().is_ok()))) {
        return (s.into(), vec![]);
    }
    let c: Vec<char> = s.chars().collect();
    let (mut out, mut lines) = (String::new(), vec![]);
    let mut known: Vec<(String, bool)> = vec![];
    let mut i = 0;
    while i < c.len() {
        if let Some(end) = skip(&c, i) {
            out.extend(&c[i..end]);
            i = end;
            continue;
        }
        let mut steps = vec![];
        let found = load(&c, i).and_then(|(op, start, end)| Some((walk(&c[start..end], op, &mut steps)?, end)));
        let Some((from, end)) = found.filter(|_| steps.len() > 1 && c.get(i.wrapping_sub(1)) != Some(&'&')) else {
            out.push(c[i]);
            i += 1;
            continue;
        };
        let after: String = c[end..].iter().take(5).collect();
        let place = after.starts_with("++") || after.starts_with("--") || after.trim_start().split(' ').next().is_some_and(|w| w.ends_with('=') && !["==", "!=", "<=", ">="].contains(&w));
        let text: String = c[i..end].iter().collect();
        let n = known.iter().position(|k| *k == (text.clone(), place)).unwrap_or_else(|| {
            known.push((text.clone(), place));
            let last = steps.last().unwrap();
            let (operand, register) = last[last.find(' ').unwrap() + 1..].rsplit_once(", ").unwrap();
            let (operand, register) = (operand.to_string(), register.to_string());
            let end = if place { format!("place{} is {operand}, {}", known.len(), &last[..last.find(' ').unwrap()]) } else { format!("load{} is {register}", known.len()) };
            if place {
                steps.pop();
            }
            lines.push(format!("  {}{}: {from} in %rax; {}; {end}\n    in C: {text}\n", if place { "place" } else { "load" }, known.len(), steps.join("; ")));
            known.len() - 1
        });
        out += &format!("{}{}", if place { "place" } else { "load" }, n + 1);
        i = end;
    }
    (out, lines)
}

/// The steps to load from an address, and the variable they start from.
fn walk(address: &[char], op: &str, steps: &mut Vec<String>) -> Option<String> {
    let whole = address[0] == '(' && matching(address, 0) == address.len();
    let inner: String = if whole { &address[1..address.len() - 1] } else { address }.iter().collect();
    let (base, off) = split(&inner);
    let b: Vec<char> = base.chars().collect();
    let from = match load(&b, 0) {
        Some((op, start, end)) if end == b.len() => walk(&b[start..end], op, steps)?,
        _ if b.iter().all(|c| c.is_alphanumeric() || *c == '_') => base,
        _ => return None,
    };
    let number = uncommented(&off);
    if number.trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) {
        steps.push(op.replace("()", &format!("{}(%rax)", if number == "0" { "" } else { &number })));
    } else {
        steps.push(format!("add {off}"));
        steps.push(op.replace("()", "(%rax)"));
    }
    Some(from)
}

/// `*(type *)operand` at `i`: the name of the type, and where the operand is.
fn load(c: &[char], i: usize) -> Option<(&'static str, usize, usize)> {
    if c[i] != '*' || c.get(i + 1) != Some(&'(') || i > 0 && c[i - 1] == '*' {
        return None;
    }
    let start = matching(c, i + 1);
    let name = access(&c[i + 2..start - 1].iter().collect::<String>())?;
    let mut end = match c.get(start)? {
        '(' => matching(c, start),
        '*' => return load(&c[start..], 0).map(|l| (name, start, start + l.2)),
        _ => start,
    };
    // A name, call, index or further access.
    loop {
        match c.get(end) {
            Some(x) if x.is_alphanumeric() || "_.$".contains(*x) => end += 1,
            Some('(' | '[') if end > start => end = matching(c, end),
            _ => break,
        }
    }
    (end > start).then_some((name, start, end))
}

/// An address as what it starts from and what is added.
fn split(address: &str) -> (String, String) {
    let c: Vec<char> = address.chars().collect();
    let (mut i, mut first, mut other) = (0, None, false);
    while i < c.len() {
        if let Some(end) = skip(&c, i) {
            i = end;
        } else if "([".contains(c[i]) {
            i = matching(&c, i);
        } else {
            if c[i] == ' ' {
                // Operators have a space on both sides.
                match (c.get(i + 1), c.get(i + 2)) {
                    (Some('+' | '-'), Some(' ')) => first = first.or(Some(i)),
                    (Some('*'), Some(' ')) => {}
                    _ => other = true,
                }
                i += 2;
            }
            i += 1;
        }
    }
    let (base, off) = match first {
        Some(p) if !other => {
            let rest: String = c[p + 3..].iter().collect();
            (c[..p].iter().collect(), if c[p + 1] == '-' { format!("-{rest}") } else { rest })
        }
        _ => (address.to_string(), "0".to_string()),
    };
    (base, off)
}

/// The end of the string, character constant or comment at `i`.
fn skip(c: &[char], i: usize) -> Option<usize> {
    let n = c.len();
    match c[i] {
        '/' if c.get(i + 1) == Some(&'*') => Some((i + 2..n).find(|&k| c[k] == '*' && c.get(k + 1) == Some(&'/')).map_or(n, |k| k + 2)),
        q @ ('"' | '\'') => {
            let mut k = i + 1;
            while k < n && c[k] != q {
                k += if c[k] == '\\' { 2 } else { 1 };
            }
            Some((k + 1).min(n))
        }
        _ => None,
    }
}

/// Behind the bracket that closes the one at `i`.
fn matching(c: &[char], i: usize) -> usize {
    let (mut depth, mut k) = (0, i);
    while k < c.len() {
        if let Some(end) = skip(c, k) {
            k = end;
            continue;
        }
        match c[k] {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
        k += 1;
        if depth == 0 {
            break;
        }
    }
    k
}

/// The load through a pointer of this type.
fn access(pointer: &str) -> Option<&'static str> {
    let t = pointer.trim().strip_suffix('*')?.trim();
    Some(match t.strip_prefix("volatile ").unwrap_or(t) {
        t if t.ends_with('*') => "movq (), %rax",
        "char" | "signed char" => "movsbl (), %eax",
        "_Bool" | "unsigned char" => "movzbl (), %eax",
        "short" => "movswl (), %eax",
        "unsigned short" => "movzwl (), %eax",
        "int" | "unsigned int" => "movl (), %eax",
        "long" | "long long" | "unsigned long" | "unsigned long long" => "movq (), %rax",
        "float" => "movss (), %xmm0",
        "double" => "movsd (), %xmm0",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::chains;

    #[test]
    fn names_the_chains() {
        for (c, text, steps) in [
            ("up = *(void **)(*(void **)fs + 80/*x*/);", "up = load1;", "load1: fs in %rax; movq (%rax), %rax; movq 80(%rax), %rax; load1 is %rax"),
            ("*(int *)(*(void **)p + 4) = 1", "place1 = 1", "place1: p in %rax; movq (%rax), %rax; place1 is 4(%rax), movl"),
            ("*(int *)(*(void **)(p - 8) + (long)i * 16 + 4) == 1", "load1 == 1", "load1: p in %rax; movq -8(%rax), %rax; add (long)i * 16 + 4; movl (%rax), %eax; load1 is %eax"),
            ("load1 = *(int *)*(void **)p", "load1 = *(int *)*(void **)p", ""),
            ("*(int *)(p + 4) + a * (*(int *)b)", "*(int *)(p + 4) + a * (*(int *)b)", ""),
            ("*(int *)(*(void **)f(x) + 4)", "*(int *)(*(void **)f(x) + 4)", ""),
        ] {
            let (out, lines) = chains(c);
            assert_eq!(out, text);
            assert_eq!(lines.first().map_or("", |l| l.lines().next().unwrap().trim()), steps, "{c}");
        }
    }
}

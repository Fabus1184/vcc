//! Follows the code of one function along all its paths and looks for registers and variables
//! that are used before anything was put into them. Models forget statements, mostly the first
//! ones, and forget what a call destroys.
use crate::asm::{register, Class};
use std::collections::{BTreeMap, HashMap};

/// What a call needs and leaves behind.
#[derive(Clone, Default)]
pub struct Callee {
    pub ints: usize,
    pub floats: usize,
    pub variadic: bool,
    /// 64-bit names of the registers with the result.
    pub result: Vec<String>,
}

/// What is known about a function before its code begins.
#[derive(Default)]
pub struct Facts {
    pub registers: Vec<String>,
    /// Variables without a value, by their place.
    pub empty: BTreeMap<i64, String>,
    pub calls: BTreeMap<String, Callee>,
}

/// The registers and variables that surely have a value; `low` for those with only the lowest
/// bytes set.
#[derive(Clone, PartialEq, Default)]
struct Known {
    full: u64,
    low: u64,
    /// Those that may hold only four bytes, so no address.
    half: u64,
    slots: Vec<bool>,
}

const ARGS: [&str; 6] = ["rdi", "rsi", "rdx", "rcx", "r8", "r9"];

/// Number and bytes; %xmm0 is 16.
fn reg(name: &str) -> Option<(u8, u8)> {
    let r = register(name)?;
    match r.class {
        // The frame is always there.
        Class::Gp(_) if r.num == 4 || r.num == 5 => None,
        Class::Gp(n) => Some((r.num, n)),
        Class::High => Some((r.num - 4, 1)),
        Class::Xmm => Some((r.num + 16, 8)),
        _ => None,
    }
}

struct Line<'a> {
    op: &'a str,
    args: Vec<&'a str>,
    text: &'a str,
}

fn split(s: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (vec![], 0, 0);
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out.retain(|a| !a.is_empty());
    out
}

fn parse(code: &str) -> (Vec<Line<'_>>, HashMap<&str, usize>) {
    let (mut lines, mut labels) = (vec![], HashMap::new());
    for line in code.lines() {
        let mut l = line.split('#').next().unwrap().trim();
        while let Some((name, rest)) = l.split_once(':').filter(|(n, _)| !n.contains(|c: char| c.is_whitespace() || "%(,$\"".contains(c))) {
            labels.insert(name, lines.len());
            l = rest.trim();
        }
        for part in l.split(';').map(str::trim).filter(|p| !p.is_empty()) {
            // Constants after the code.
            if part.starts_with(".section") {
                lines.push(Line { op: "ret", args: vec![], text: part });
            }
            if part.starts_with('.') {
                continue;
            }
            let (mut op, mut rest) = part.split_once(char::is_whitespace).unwrap_or((part, ""));
            if op == "lock" {
                (op, rest) = rest.trim().split_once(char::is_whitespace).unwrap_or((rest, ""));
            }
            lines.push(Line { op, args: split(rest), text: part });
        }
    }
    (lines, labels)
}

struct Walk<'a> {
    facts: &'a Facts,
    slots: Vec<i64>,
    /// Text of the line, and what it uses.
    found: Option<Vec<String>>,
}

impl Walk<'_> {
    fn uses(&mut self, k: &mut Known, name: &str, bytes: Option<u8>, line: &str) {
        let Some((n, size)) = reg(name.trim_start_matches('%')) else { return };
        let bit = 1 << n;
        if k.full & bit == 0 && (k.low & bit == 0 || bytes.unwrap_or(size) > 2) {
            if let Some(f) = &mut self.found {
                f.push(format!("`{line}' uses {}{name}, but on some way to it nothing was put into {}", if name.starts_with('%') { "" } else { "%" }, if k.low & bit != 0 { "its upper bytes" } else { "it, or a call in between destroyed it" }));
            }
            k.full |= bit;
        }
    }
    fn sets(k: &mut Known, name: &str) {
        if let Some((n, size)) = reg(name.trim_start_matches('%')) {
            if size >= 4 { k.full |= 1 << n } else { k.low |= 1 << n }
            if size == 4 { k.half |= 1 << n } else if size == 8 { k.half &= !(1 << n) }
        }
    }
    fn address(&mut self, k: &mut Known, operand: &str, line: &str) {
        for part in operand.split('%').skip(1) {
            let name: String = part.chars().take_while(|c| c.is_alphanumeric()).collect();
            self.uses(k, &name, None, line);
        }
        // lea calculates with numbers too, and next to another register it can be an index.
        if line.starts_with("lea") {
            return;
        }
        let Some(base) = operand.rsplit_once("(%").and_then(|(_, b)| b.strip_suffix(')')) else { return };
        if let Some((n, 8)) = reg(base).filter(|r| k.half & 1 << r.0 != 0) {
            if let Some(f) = &mut self.found {
                f.push(format!("`{line}' uses %{base} as an address, but on some way to it only its 32-bit half was written; was the pointer overwritten?"));
            }
            k.half &= !(1 << n);
        }
    }
    fn slot(&mut self, k: &mut Known, operand: &str, write: bool, line: &str) {
        let Some(i) = operand.strip_suffix("(%rbp)").and_then(|n| n.parse::<i64>().ok()).and_then(|n| self.slots.iter().position(|&s| s == n)) else { return };
        if !write && !k.slots[i] {
            if let Some(f) = &mut self.found {
                f.push(format!("`{line}' uses the variable {}, but on some way to it nothing was stored there; is a statement missing?", self.facts.empty[&self.slots[i]]));
            }
        }
        k.slots[i] = true;
    }

    fn step(&mut self, l: &Line, k: &mut Known) {
        let (op, line) = (l.op, l.text);
        let is_reg = |a: &str| a.starts_with('%') && !a.contains(['(', ':']);
        // imul and sub end like that without a size too.
        let bare = if ["imul", "mul", "sub", "sbb"].contains(&op) { op } else { op.strip_suffix(['b', 'w', 'l', 'q']).unwrap_or(op) };
        if op.starts_with("call") {
            let target = l.args.first().copied().unwrap_or("");
            self.address(k, target, line);
            let callee = self.facts.calls.get(target.split('@').next().unwrap());
            if let Some(c) = callee {
                ARGS[..c.ints.min(6)].iter().for_each(|r| self.uses(k, r, Some(1), line));
                (0..c.floats.min(8)).for_each(|i| self.uses(k, &format!("xmm{i}"), None, line));
                if c.variadic {
                    self.uses(k, "al", None, line);
                }
            }
            (k.full, k.low, k.half) = (0, 0, 0);
            match callee {
                Some(c) => c.result.iter().for_each(|r| Self::sets(k, r)),
                None => ["rax", "rdx", "xmm0", "xmm1"].iter().for_each(|r| Self::sets(k, r)),
            }
            return;
        }
        if op.starts_with('j') {
            return self.address(k, l.args.first().copied().unwrap_or(""), line);
        }
        match op {
            "cltq" | "cwtl" | "cdqe" | "cqto" | "cltd" | "cdq" | "cqo" => {
                self.uses(k, "eax", None, line);
                return Self::sets(k, if op.starts_with("clt") && op.ends_with('d') || op.starts_with("cq") || op == "cdq" { "rdx" } else { "rax" });
            }
            // Everything about strings is in fixed registers.
            "rep" | "repe" | "repz" | "repne" | "repnz" => {
                ["rdi", "rcx"].iter().for_each(|r| self.uses(k, r, None, line));
                return;
            }
            _ => {}
        }
        let Some((&last, sources)) = l.args.split_last() else { return };
        // Clearing a register needs no value in it.
        if ["xor", "sub", "sbb", "pxor", "xorps", "xorpd"].contains(&bare) && sources == [last] && is_reg(last) {
            return Self::sets(k, last);
        }
        for s in sources {
            if op.starts_with("lea") {
                self.slot(k, s, true, line);
            } else {
                self.slot(k, s, false, line);
            }
            self.address(k, s, line);
        }
        let alone = sources.is_empty();
        if alone && ["mul", "imul", "div", "idiv"].contains(&bare) {
            self.slot(k, last, false, line);
            self.address(k, last, line);
            self.uses(k, "eax", Some(1), line);
            if bare.ends_with("div") {
                self.uses(k, "edx", Some(1), line);
            }
            Self::sets(k, "rax");
            return Self::sets(k, "rdx");
        }
        let compares = ["cmp", "test", "ucomi", "comi"].iter().any(|c| op.starts_with(c)) || bare == "bt";
        let only_writes = !compares && match alone {
            true => op.starts_with("set") || op.starts_with("fst") || op.starts_with("fist"),
            false => ["mov", "lea", "cvt", "sqrt", "pshufd", "bsf", "bsr", "popcnt", "round"].iter().any(|w| op.starts_with(w)) || bare == "imul" && l.args.len() == 3,
        };
        if is_reg(last) {
            if !only_writes {
                self.uses(k, last, None, line);
            }
            if !compares {
                Self::sets(k, last);
                // Addresses of the program itself fit.
                if sources.first().is_some_and(|s| s.starts_with('$')) && op.starts_with("mov") {
                    if let Some((n, _)) = reg(&last[1..]) {
                        k.half &= !(1 << n);
                    }
                }
            }
        } else {
            self.slot(k, last, only_writes, line);
            self.address(k, last, line);
        }
    }
}

/// What looks wrong, most important first. It is not always wrong: whether a path is ever taken is
/// not known here, and the C may use such a variable itself.
pub fn doubts(code: &str, facts: &Facts) -> Vec<String> {
    let (lines, labels) = parse(code);
    let slots: Vec<i64> = facts.empty.keys().copied().collect();
    let mut start = Known { slots: vec![false; slots.len()], ..Default::default() };
    facts.registers.iter().for_each(|r| Walk::sets(&mut start, r));
    let mut walk = Walk { facts, slots, found: None };
    let mut states: Vec<Option<Known>> = vec![None; lines.len()];
    let mut todo = vec![];
    let reach = |i: usize, k: &Known, states: &mut Vec<Option<Known>>, todo: &mut Vec<usize>| {
        let Some(old) = states.get_mut(i) else { return };
        let new = match &old {
            // Known is only what is known on every way here.
            Some(o) => Known { full: o.full & k.full, low: (o.low | o.full) & (k.low | k.full), half: o.half | k.half, slots: o.slots.iter().zip(&k.slots).map(|(a, b)| *a && *b).collect() },
            None => k.clone(),
        };
        if old.as_ref() != Some(&new) {
            *old = Some(new);
            todo.push(i);
        }
    };
    reach(0, &start, &mut states, &mut todo);
    while let Some(i) = todo.pop() {
        let (l, mut k) = (&lines[i], states[i].clone().unwrap());
        walk.step(l, &mut k);
        if ["ret", "retq", "ud2", "hlt"].contains(&l.op) {
            continue;
        }
        if let Some(target) = l.args.first().filter(|_| l.op.starts_with('j')) {
            // Numeric labels like 1f are rare here and not followed.
            if target.starts_with('*') {
                labels.values().for_each(|&j| reach(j, &k, &mut states, &mut todo));
            } else if let Some(&j) = labels.get(target) {
                reach(j, &k, &mut states, &mut todo);
            }
            if l.op == "jmp" || l.op == "jmpq" {
                continue;
            }
        }
        reach(i + 1, &k, &mut states, &mut todo);
    }
    walk.found = Some(vec![]);
    for (l, k) in lines.iter().zip(states) {
        if let Some(mut k) = k {
            walk.step(l, &mut k);
        }
    }
    let mut found = walk.found.unwrap();
    found.dedup();
    found.truncate(8);
    found
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_what_is_missing() {
        let facts = Facts {
            registers: vec!["rdi".into()],
            empty: [(-12, "i".to_string()), (-24, "p".to_string())].into(),
            calls: [
                ("f".to_string(), Callee { ints: 1, result: vec!["rax".into()], ..Default::default() }),
                ("printf".to_string(), Callee { ints: 1, variadic: true, result: vec!["rax".into()], ..Default::default() }),
            ].into(),
        };
        for (code, want) in [
            ("movl $0, -12(%rbp)\n.La: cmpl $5, -12(%rbp)\njge .Lreturn\nincl -12(%rbp)\njmp .La", ""),
            (".La: cmpl $5, -12(%rbp)\njge .Lreturn\nincl -12(%rbp)\njmp .La", "variable i"),
            ("testq %rdi, %rdi\nje .La\nmovl $1, -12(%rbp)\n.La: movl -12(%rbp), %eax", "variable i"),
            ("leaq -24(%rbp), %rdi\ncall f\nmovq -24(%rbp), %rax", ""),
            ("movq %rdi, %rcx\ncall f\nmovq (%rcx), %rax", "uses %rcx"),
            ("call f\ncall f", "uses %rdi"),
            ("call f\nmovq %rax, %rdi\ncall f\nmovq %rax, -24(%rbp)", ""),
            ("call printf", "uses %al"),
            ("xorl %eax, %eax\ncall printf", ""),
            ("call f\ntestb %al, %al\nsete %cl\nmovzbl %cl, %ecx\nmovl %ecx, %edx", ""),
            ("cmpq $0, %rdi\nsete %cl\nmovl %ecx, %edx", "upper bytes"),
            ("movl %edi, %eax\ncltd\nidivl %edi\nmovl %edx, %eax", ""),
            ("movl 32(%rdi), %edi\naddl 108(%rdi), %edi", "uses %rdi as an address"),
            ("movl 32(%rdi), %eax\nmovq (%rdi,%rax,8), %rax\nmovl (%rax), %eax", ""),
            ("movl 32(%rdi), %eax\nleal 1(%rax), %ecx", ""),
            ("movl $text, %eax\nmovb (%rax), %al", ""),
            ("imull $320, -8(%rbp), %eax\nimul $3, %rax, %rdx", ""),
            ("subl %ecx, %ecx\nsub %edx, %edx", ""),
            ("movl $2, %eax\nimul %ecx", "uses %ecx"),
            ("jmp .Lb\n.La: movl %ecx, %eax\njmp .Lreturn\n.Lb: movl $1, %ecx\njmp .La", ""),
        ] {
            let got = doubts(code, &facts).join("\n");
            assert!(if want.is_empty() { got.is_empty() } else { got.contains(want) }, "{code}\ngot: {got}");
        }
    }
}

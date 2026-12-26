//! --raw: the model writes machine code, byte by byte. Only distances have names, because
//! nobody knows them before linking. No instruction is ever encoded here.
use crate::asm::assemble;
use crate::llm::SYSTEM;
use tracing::debug;

type Res<T> = Result<T, String>;

/// What the assembly prompt says, and what it says for bytes.
const INSTEAD: [(&str, &str); 6] = [
    ("Answer with the assembly of its body in AT&T syntax. Output only assembly: no\nprose, no Markdown.", "Answer with the machine code of its body, as hex bytes. Output only that: no\nprose, no Markdown.\n\n- There is no assembler behind you: you encode every instruction yourself. Write one instruction\n  per line, its bytes as two-digit hex, then # and only that instruction in AT&T syntax:\n    .Lbody:\n    8b 45 f8                 # mov -8(%rbp),%eax\n    48 8d 3d rel32(.Lstr0)   # lea .Lstr0(%rip),%rdi\n    e8 rel32(puts)           # call puts\n    0f 84 rel32(.Lreturn)    # je .Lreturn\n    83 3d rel32(count-1) 05  # cmpl $5,count(%rip)\n  Only the bytes are used; the comments are for checking them.\n- Distances are filled in for you: rel32(name) is 4 bytes and rel8(name) is 1 byte, the distance\n  from the end of this field to the name. name+8 and name-1 work too: where an immediate follows\n  the field, subtract the size of the immediate. Use rel8 only for jumps that surely stay within\n  127 bytes. Never count a distance yourself; everything outside the function is reached with rel32.\n- Mind the REX prefix: 48 for 64-bit operands, 44 for %r8 to %r15 in the reg field, 41 in the\n  rm field, 40 for %sil and %dil. Displacements from %rbp are signed: 1 byte (mod 01) from -128 to\n  127, otherwise 4 bytes (mod 10), little-endian."),
    ("push, pop, leave or ret.", "push, pop, leave or ret. Below, assembly only names the instructions meant."),
    ("- The assembler is small: integer instructions and SSE2, and x87 only for long\n  double. No AVX, no macros.\n", "- Use integer instructions and SSE2, and x87 only for long double. No AVX.\n"),
    ("put it after the code in\n  .section .rodata. Emit no .globl, .type, .size or .cfi directives.", "put its label and\n  bytes after the last jump. There are no directives."),
    ("jmp .Lreturn. Never", "jump there: e9 rel32(.Lreturn). Never"),
    ("Your\n  code goes", "Your\n  machine code goes"),
];

pub fn system() -> String {
    INSTEAD.iter().fold(SYSTEM.into(), |s: String, (from, to)| s.replacen(from, to, 1))
}

/// The answer as data directives, line by line.
pub fn directives(text: &str) -> Res<String> {
    let (mut out, mut errors) = (String::new(), vec![]);
    for (n, line) in text.lines().enumerate() {
        let (code, comment) = line.split_once('#').unwrap_or((line, ""));
        match code.split_whitespace().map(piece).collect::<Res<Vec<_>>>() {
            Ok(p) if comment.is_empty() => out += &format!("{}\n", p.join("; ")),
            Ok(p) => out += &format!("{}  # {}\n", p.join("; "), comment.trim()),
            Err(e) => errors.push(format!("line {}: `{}': {e}", n + 1, line.trim())),
        }
    }
    if errors.is_empty() { Ok(out) } else { Err(errors.join("\n")) }
}

/// What the bytes are meant to be, for the checks that read assembly. Models rarely get the bytes
/// of an instruction wrong, but often enough the instruction. The flag tells whether every line
/// says it clearly.
pub fn meaning(text: &str) -> (String, bool) {
    let (mut out, mut clear) = (String::new(), true);
    for line in text.lines() {
        let (code, comment) = line.split_once('#').unwrap_or((line, ""));
        for label in code.split_whitespace().filter(|p| p.ends_with(':')) {
            out += &format!("{label} ");
        }
        if code.split_whitespace().any(|p| !p.ends_with(':')) {
            // Alone it does not know the labels of the function, but it may name any symbol.
            let said = comment.trim().split("  ").next().unwrap();
            if !said.is_empty() && assemble("comment", &said.replace(".L", "L")).is_ok() {
                out += &format!("    {said}");
            } else {
                clear = false;
                debug!(line, "the comment does not say it clearly");
            }
        }
        out.push('\n');
    }
    (out, clear)
}

fn piece(p: &str) -> Res<String> {
    let name = |n: &str| !n.is_empty() && !n.starts_with(|c: char| c.is_ascii_digit()) && n.chars().all(|c| c.is_alphanumeric() || "_.$".contains(c));
    if let Some(l) = p.strip_suffix(':') {
        return if name(l) && l.starts_with(".L") { Ok(p.into()) } else { Err(format!("labels start with .L, not `{l}'")) };
    }
    for (field, directive, size) in [("rel8(", ".byte", 1), ("rel32(", ".long", 4)] {
        if let Some(to) = p.strip_prefix(field).and_then(|p| p.strip_suffix(')')) {
            let (symbol, offset) = to.split_at(to.find(['+', '-']).unwrap_or(to.len()));
            // Also name+8-1: every sign is followed by a number.
            let sound = offset.is_empty() || offset[1..].split(['+', '-']).all(|n| n.parse::<u32>().is_ok());
            if !name(symbol) || !sound {
                return Err(format!("`{to}' is not a name, name+number or name-number"));
            }
            return Ok(format!("{directive} {symbol}{offset}-{size}-."));
        }
    }
    if p.len() % 2 == 0 && p.bytes().all(|c| c.is_ascii_hexdigit()) {
        let bytes: Vec<String> = (0..p.len()).step_by(2).map(|i| format!("0x{}", &p[i..i + 2])).collect();
        return Ok(format!(".byte {}", bytes.join(",")));
    }
    Err(format!("`{p}' is not a hex byte, a label or rel8(name) or rel32(name)"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt() {
        let system = INSTEAD.iter().fold(SYSTEM.to_string(), |s, (from, to)| {
            assert_eq!(s.matches(from).count(), 1, "{from}");
            s.replace(from, to)
        });
        assert_eq!(system, self::system());
    }

    #[test]
    fn comments() {
        assert_eq!(meaning(".Lbody:\n31 c0 # xorl %eax,%eax  zero\n.La: eb rel8(.La) # jmp .La"), (".Lbody: \n    xorl %eax,%eax\n.La:     jmp .La\n".into(), true));
        assert_eq!(meaning("89 45 f8 # movl %eax,(%i)\n90"), ("\n\n".into(), false));
    }

    #[test]
    fn bytes() {
        assert_eq!(directives(".Lbody:\n48 8d3d rel32(.Lstr0+8-1) # lea; x\neb rel8(.Lx)").unwrap(), ".Lbody:\n.byte 0x48; .byte 0x8d,0x3d; .long .Lstr0+8-1-4-.  # lea; x\n.byte 0xeb; .byte .Lx-1-.\n");
        for bad in ["mov %eax, %ebx", "4", "rel32(4)", "rel8(a+b)", "rel8(a+)", "rel8(a+-1)", "main:", "abs32(x)"] {
            assert!(directives(bad).is_err(), "{bad}");
        }
    }
}

//! Tests of everything except the model: no network, no cost.
//! gcc and as appear here only to produce input and to check encodings.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn dir(test: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(cmd: &str, args: &[&str]) -> Output {
    Command::new(cmd).args(args).output().unwrap_or_else(|e| panic!("{cmd}: {e}"))
}

fn ok(cmd: &str, args: &[&str]) -> String {
    let o = run(cmd, args);
    assert!(o.status.success(), "{cmd} {args:?}\n{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).into_owned()
}

const VCC: &str = env!("CARGO_BIN_EXE_vcc");
const TESTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Disassembly of an object, without the file name.
fn code(obj: &Path) -> Vec<String> {
    let d = ok("objdump", &["-dr", "--no-show-raw-insn", s(obj)]);
    // Padding may differ, as long as everything after it lands on the same address.
    let nop = |l: &str| l.contains("\tnop") || l.contains(" nopw ") || l.contains("xchg   %ax,%ax");
    d.lines().skip(3).filter(|l| !nop(l)).map(|l| l.replace("R_X86_64_REX_GOTPCRELX", "R_X86_64_GOTPCREL").replace("R_X86_64_GOTPCRELX", "R_X86_64_GOTPCREL").replace("PLT32", "PC32")).collect()
}

fn same_as_gas(asm: &Path) {
    let (ours, theirs) = (asm.with_extension("vcc.o"), asm.with_extension("gas.o"));
    ok(VCC, &["-c", s(asm), "-o", s(&ours)]);
    ok("as", &[s(asm), "-o", s(&theirs)]);
    let (a, b) = (code(&ours), code(&theirs));
    for (a, b) in a.iter().zip(&b) {
        assert_eq!(a, b, "{} (left: vcc, right: as)", asm.display());
    }
    assert_eq!(a.len(), b.len());
}

/// Newer than some versions of as.
#[test]
fn base64() {
    let d = dir("base64");
    let dump = |name: &str, text: &str| {
        let f = d.join(name);
        std::fs::write(&f, format!(".data\n{text}\n")).unwrap();
        ok(VCC, &["-c", s(&f), "-o", s(&f.with_extension("o"))]);
        ok("objdump", &["-s", "-j", ".data", s(&f.with_extension("o"))]).lines().skip(3).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(dump("a.s", ".base64 \"IAwKDQkLAA==\", \"/+8B\""), dump("b.s", ".byte 32, 12, 10, 13, 9, 11, 0, 255, 239, 1"));
}

/// gcc's output for every test program, assembled and linked by vcc, must run correctly.
#[test]
fn builds_gcc_output() {
    let d = dir("gcc");
    for entry in std::fs::read_dir(TESTS).unwrap() {
        let c = entry.unwrap().path();
        if c.extension().is_none_or(|e| e != "c") {
            continue;
        }
        let read = |ext: &str| std::fs::read_to_string(c.with_extension(ext)).ok();
        let name = c.file_stem().unwrap().to_str().unwrap();
        for opt in ["-O0", "-O2", "-fPIE"] {
            let asm = d.join(format!("{name}{opt}.s"));
            let pie = if opt == "-fPIE" { "-fPIE" } else { "-fno-pie" };
            ok("gcc", &["-w", "-S", opt, pie, s(&c), "-o", s(&asm)]);
            same_as_gas(&asm);
            for input in [asm.clone(), asm.with_extension("vcc.o"), asm.with_extension("gas.o")] {
                let exe = asm.with_extension("exe");
                ok(VCC, &[s(&input), "-o", s(&exe), "-lm"]);
                let o = run(s(&exe), &[]);
                assert_eq!(String::from_utf8_lossy(&o.stdout), read("expected").unwrap(), "{}", input.display());
                assert_eq!(o.status.code(), Some(read("exit").map_or(0, |e| e.trim().parse().unwrap())));
            }
            // Our objects must also work with the system linker.
            let exe = asm.with_extension("ld.exe");
            ok("gcc", &["-no-pie", s(&asm.with_extension("vcc.o")), "-o", s(&exe), "-lm"]);
            assert_eq!(String::from_utf8_lossy(&run(s(&exe), &[]).stdout), read("expected").unwrap(), "{}", asm.display());
        }
    }
}

/// Every instruction form we claim to know, in many operand shapes.
#[test]
fn encodes_like_gas() {
    let mut t = String::from(".globl ext\next: nop\nlocal: nop\n");
    let mut add = |l: String| t += &(l + "\n");
    let regs = [("b", ["%al", "%cl", "%sil", "%r9b"]), ("w", ["%ax", "%cx", "%si", "%r9w"]), ("l", ["%eax", "%ecx", "%esi", "%r9d"]), ("q", ["%rax", "%rcx", "%rsi", "%r9"])];
    let mems = [
        "(%rax)", "(%rsp)", "(%rbp)", "(%r12)", "(%r13)", "-8(%rbp)", "8(%rsp)", "-300(%rbp)", "(%rax,%rcx)", "4(%r13,%r9,8)", "(,%rcx,4)", "sym(%rip)", "sym+4(%rip)", "sym(,%rax,8)",
        "sym(%rbx)", "sym", "local(%rip)", "%fs:40", "0x1234", "(%rbp,%rax,2)",
    ];
    for (x, r) in regs {
        for m in mems {
            for op in ["mov", "add", "cmp", "xor"] {
                add(format!("{op}{x} {}, {m}\n{op}{x} {m}, {}", r[3], r[2]));
                add(format!("{op}{x} $5, {m}\n{op}{x} $-100, {m}"));
            }
            add(format!("test{x} $7, {m}\ntest{x} {}, {m}\nneg{x} {m}\nsar{x} {m}\nshl{x} $3, {m}\nshr{x} %cl, {m}", r[1]));
        }
        for a in r {
            for b in r {
                for op in ["mov", "add", "or", "adc", "sbb", "and", "sub", "xor", "cmp", "test", "xchg"] {
                    if !(op == "xchg" && a == b) {
                        add(format!("{op} {a}, {b}"));
                    }
                }
                if x != "b" {
                    add(format!("imul {a}, {b}\nimul{x} $3, {a}, {b}\nimul{x} $1000, {a}, {b}\ncmovne {a}, {b}\ncmovl{x} {a}, {b}\nbsf {a}, {b}\nbsr {a}, {b}\npopcnt {a}, {b}\nbt {a}, {b}\nshld $3, {a}, {b}\nshrd %cl, {a}, {b}"));
                }
                add(format!("cmpxchg {a}, (%rdi)\nlock xadd{x} {a}, (%r8)"));
            }
            for op in ["inc", "dec", "not", "neg", "mul", "imul", "div", "idiv", "sall", "shr", "sar", "rol", "ror"] {
                let op = op.trim_end_matches("ll").to_string() + if op == "sall" { "l" } else { "" };
                if op != "sal" {
                    add(format!("{op} {a}"));
                }
            }
            for k in ["0", "1", "-1", "100", "-128"] {
                add(format!("mov{x} ${k}, {a}\nadd{x} ${k}, {a}\ncmp{x} ${k}, {a}\nand{x} ${k}, {a}\ntest{x} ${k}, {a}"));
            }
            for k in ["1", "3", "7"] {
                add(format!("shl{x} ${k}, {a}\nsar{x} ${k}, {a}"));
            }
            if x != "b" {
                add(format!("mov{x} $1000, {a}\nadd{x} $1000, {a}\ncmp{x} $1000, {a}\nlea{x} 5(%rdi,%rsi,4), {a}"));
            }
        }
    }
    for a in regs[3].1 {
        add(format!("push {a}\npop {a}\ncall *{a}\njmp *{a}\nmovabsq $0x123456789abcdef0, {a}\nmovq $0x123456789abc, {a}\nmovq $0xffffffff, {a}\nmovq $sym, {a}\nbswap {a}\nleaq sym(%rip), {a}\nmovq sym@GOTPCREL(%rip), {a}"));
        add(format!("cvtsi2sdq {a}, %xmm3\ncvttsd2siq %xmm9, {a}\nmovq {a}, %xmm8\nmovq %xmm1, {a}\nmovslq %r9d, {a}\nmovslq (%rdi), {a}\nmovzbq %sil, {a}\nmovsbq 3(%rax), {a}\nmovzwq %cx, {a}\nmovswq %r9w, {a}"));
    }
    for a in regs[2].1 {
        add(format!("movzbl %r9b, {a}\nmovzbl %ah, %ebx\nmovsbl (%rdi,%rcx), {a}\nmovzwl %si, {a}\nmovswl 2(%rdi), {a}\nmovzbw %al, %cx\ncvtsi2sd {a}, %xmm0\ncvtsi2ssl {a}, %xmm9\ncvttss2si %xmm3, {a}\ncvttsd2si 8(%rsp), {a}\nmovd {a}, %xmm2\nmovd %xmm11, {a}\nbswap {a}\nmovmskpd %xmm2, {a}\npmovmskb %xmm9, {a}"));
    }
    for c in ["o", "no", "b", "ae", "e", "ne", "be", "a", "s", "ns", "p", "np", "l", "ge", "le", "g"] {
        add(format!("set{c} %al\nset{c} %r9b\nset{c} %sil\nset{c} -1(%rbp)\nj{c} local\nj{c} undefined\ncmov{c} %rax, %r9"));
    }
    let mut sse: Vec<String> = vec![];
    for op in ["add", "sub", "mul", "div", "min", "max", "sqrt"] {
        sse.extend(["ss", "sd", "ps", "pd"].map(|e| format!("{op}{e}")));
    }
    sse.extend("ucomiss ucomisd comiss comisd cvtss2sd cvtsd2ss cvtps2pd cvtpd2ps cvtdq2pd cvtdq2ps cvttps2dq cvtps2dq cvttpd2dq cvtpd2dq andps andpd andnps andnpd orps orpd xorps xorpd unpcklps unpcklpd unpckhps unpckhpd punpcklbw punpcklwd punpckldq punpcklqdq punpckhbw punpckhwd punpckhdq punpckhqdq packsswb packssdw packuswb pcmpgtb pcmpgtw pcmpgtd pcmpeqb pcmpeqw pcmpeqd paddb paddw paddd paddq psubb psubw psubd psubq pmullw pmulhw pmulhuw pmuludq pmaddwd pand pandn por pxor pmaxub pminub pmaxsw pminsw pavgb pavgw psadbw movss movsd movaps movapd movups movupd movdqa movdqu movq cmpeqsd cmpltss cmpnlepd psllw pslld psllq psrlw psrld psrlq psraw psrad".split(' ').map(String::from));
    for op in &sse {
        add(format!("{op} %xmm1, %xmm2\n{op} %xmm9, %xmm3\n{op} %xmm4, %xmm12\n{op} 16(%rsp), %xmm5\n{op} sym(%rip), %xmm10"));
    }
    for op in ["movss", "movsd", "movaps", "movapd", "movups", "movupd", "movdqa", "movdqu", "movlps", "movhps", "movlpd", "movhpd", "movd", "movq"] {
        add(format!("{op} %xmm1, (%rdi)\n{op} %xmm9, sym(%rip)\n{op} 8(%r9), %xmm3"));
    }
    for op in ["pshufd", "pshuflw", "pshufhw", "shufps", "shufpd", "cmpsd", "roundsd", "roundss"] {
        add(format!("{op} $1, %xmm1, %xmm9\n{op} $2, sym(%rip), %xmm3"));
    }
    for op in ["psllw", "pslld", "psllq", "psrlw", "psrld", "psrlq", "psraw", "psrad", "pslldq", "psrldq"] {
        add(format!("{op} $4, %xmm3\n{op} $4, %xmm13"));
    }
    add("movhlps %xmm1, %xmm9\nmovlhps %xmm8, %xmm2\npushq $5\npushq $500\npushq $sym\npushq 8(%rax)\npopq (%rbx)\ncall ext\ncall undefined\ncall undefined@PLT\njmp undefined\njmp local\ncall *sym(%rip)\njmp *sym(,%rax,8)\ncall *8(%rax)\nret\nret $8\nleave\nnop\nnopw 0(%rax,%rax,1)\nint $3\nint $0x80\nsyscall\ncltq\ncqto\ncltd\ncwtl\nrep stosq\nrep movsb\nrepe cmpsb\nrepne scasb\nlock incl (%rax)\nmfence\npause\nendbr64\nud2\nmovl $sym, %edi\nmovl $sym+4, 8(%rsp)\ncmpq $sym, %rax\nbtsq $3, (%rax)\nmovb %ah, (%rax)\nmovb $1, %dh\nmovl $'a', %eax\nmovl $'\\n', %eax\nmovl $(1 << 4) + 3, %eax".into());
    for op in "flds fldl fldt fsts fstl fstps fstpl fstpt filds fildl fildq fildll fists fistl fistps fistpl fistpq fistpll fisttps fisttpl fisttpq fisttpll fldcw fnstcw fstcw fnstsw fstsw fadds faddl fmuls fmull fsubs fsubl fsubrs fsubrl fdivs fdivl fdivrs fdivrl fcoms fcompl fiadds fiaddl fimull fisubl fisubrl fidivl fidivrs".split(' ') {
        add(format!("{op} -16(%rbp)\n{op} sym(%rip)\n{op} 8(%r9,%rcx,4)"));
    }
    for op in "fnop fchs fabs ftst fxam fld1 fldl2t fldl2e fldpi fldlg2 fldln2 fldz f2xm1 fyl2x fptan fpatan fxtract fprem1 fdecstp fincstp fprem fyl2xp1 fsqrt fsincos frndint fscale fsin fcos fninit finit fnclex fwait fucompp fcompp fxch faddp fmulp fsubp fsubrp fdivp fdivrp fucom fucomp fucomip".split(' ') {
        add(op.into());
    }
    for i in [0, 1, 7] {
        for op in ["fld", "fst", "fstp", "ffree", "fxch", "fadd", "fsub", "fsubr", "fmul", "fdiv", "fdivr", "fucom", "fucomp"] {
            add(format!("{op} %st({i})"));
        }
        for op in ["fadd", "fsub", "fsubr", "fmul", "fdiv", "fdivr"] {
            add(format!("{op} %st({i}), %st\n{op} %st, %st({i})\n{op}p %st, %st({i})"));
        }
        for op in ["fucomi", "fcomi", "fucomip", "fcomip", "fcmovb", "fcmove", "fcmovbe", "fcmovu", "fcmovnb", "fcmovne", "fcmovnbe", "fcmovnu"] {
            add(format!("{op} %st({i}), %st"));
        }
    }
    add("fnstsw %ax\nfstp %st".into());
    // Branch relaxation around the 127-byte limit, in both directions.
    for n in [120, 125, 126, 127, 128, 130] {
        add(format!("jmp 1f\n.skip {n}, 0x90\n1:\nje 1b\n2: .skip {n}, 0x90\njne 2b\njmp 2b"));
    }
    let f = dir("insns").join("all.s");
    std::fs::write(&f, t).unwrap();
    same_as_gas(&f);
}

/// Sections and data directives, byte for byte.
#[test]
fn data_like_gas() {
    let f = dir("data").join("data.s");
    let text = ".data\n.globl a\na: .long 1, -1, 0x10, 010\n.byte 'x', '\\n', 255\n.align 8\nb: .quad a, b+8, 5\n.string \"tab\\t \\\"q\\\" \\101\\x42 # no; comment\"\n.asciz \"x\", \"y\"\n.ascii \"no nul\"\n.zero 3\n.fill 2, 4, 7\n.double 1.5, -0.1, 1e300\n.float 0.1\n.short 1, 2\nc: .long . - a, c - b\n.section .rodata\n.L1: .long .L2 - .L1, .L1 - .L1 /* multi\nline */\n.L2: .quad .L1\n.set K, 40 + 2\n.long K, K * 2\nN = 3\n.byte N\n";
    std::fs::write(&f, text).unwrap();
    let (ours, theirs) = (f.with_extension("vcc.o"), f.with_extension("gas.o"));
    ok(VCC, &["-c", s(&f), "-o", s(&ours)]);
    ok("as", &[s(&f), "-o", s(&theirs)]);
    for sec in [".data", ".rodata"] {
        let dump = |o: &Path| ok("objdump", &["-s", "-j", sec, s(o)]).lines().skip(3).collect::<Vec<_>>().join("\n");
        assert_eq!(dump(&ours), dump(&theirs));
        let relocs = |o: &Path| ok("objdump", &["-r", "-j", sec, s(o)]).lines().skip(3).collect::<Vec<_>>().join("\n");
        assert_eq!(relocs(&ours), relocs(&theirs));
    }
}

/// The assembler must reject nonsense, because its errors drive the retry loop.
#[test]
fn rejects_bad_assembly() {
    let f = dir("bad").join("bad.s");
    for (line, want) in [
        ("movq %eax, %rbx", "size"),
        ("movl %eax", "operand"),
        ("frobnicate %rax", "unknown instruction"),
        ("vaddsd %xmm0, %xmm1, %xmm2", "unknown instruction"),
        ("mov $1, (%rax)", "suffix"),
        ("movq (%rax), (%rbx)", "memory"),
        ("addq $0x123456789, %rax", "32 bits"),
        ("movb $300, %al", "does not fit"),
        ("jmp .Lnowhere", "undefined local label"),
        ("jmp 5f", "undefined local label"),
        ("x: nop\nx: nop", "already defined"),
        ("movb %ah, %r8b", "REX"),
        ("movl 8(%eax), %eax", "64-bit"),
        ("call *%eax", "operand"),
        (".bogus 3", "unknown directive"),
        ("movl %eax, %ebx, %ecx", "operand"),
        ("shlq %rcx, %rax", "%cl"),
        ("sete %eax", "8-bit"),
    ] {
        std::fs::write(&f, format!("{line}\n")).unwrap();
        let o = run(VCC, &["-c", s(&f), "-o", s(&f.with_extension("o"))]);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(want), "{line}: {err}");
    }
}

/// Linker features the test programs do not reach.
#[test]
fn links() {
    let d = dir("link");
    let write = |n: &str, t: &str| {
        std::fs::write(d.join(n), t).unwrap();
        d.join(n)
    };
    let a = write(
        "a.c",
        "#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#include <errno.h>\nextern char **environ; extern int shared; int twice(int); extern int (*table[])(const char *);\nint common;\nstatic void bye(void) { puts(\"bye\"); }\n__attribute__((constructor)) static void hi(void) { puts(\"hi\"); }\n__attribute__((destructor)) static void end(void) { puts(\"end\"); }\n__attribute__((weak)) void missing(void);\nint main(int argc, char **argv) {\natexit(bye); setenv(\"VCC\", \"yes\", 1);\nint seen = 0; for (char **e = environ; *e; e++) seen |= !strcmp(*e, \"VCC=yes\");\nerrno = 0; fopen(\"/nonexistent\", \"r\");\ntable[0](\"table\"); int (*p)(const char *) = puts;\nfprintf(stdout, \"%d %d %d %d %d %d %s\\n\", argc, seen, errno == ENOENT, twice(shared), p == table[0], missing == 0, argv[1]);\nreturn 0; }\n",
    );
    let b = write("b.c", "#include <stdio.h>\nint common; int shared = 21; int twice(int x) { return 2 * x; } int (*table[])(const char *) = { puts };\n");
    for flags in [["-fno-pie", "-fcommon"], ["-fPIE", "-fcommon"], ["-fPIC", "-fno-plt"]] {
        let extra = if flags[0] == "-fPIC" { "-Wl,--as-needed" } else { "-w" };
        let mut objs = vec![];
        for f in [&a, &b] {
            let o = f.with_extension("o");
            ok("gcc", &["-w", "-O1", "-fcommon", "-c", flags[0], flags[1], extra, s(f), "-o", s(&o)]);
            objs.push(o);
        }
        let exe = d.join("exe");
        ok(VCC, &[s(&objs[0]), s(&objs[1]), "-o", s(&exe)]);
        assert_eq!(ok(s(&exe), &["arg"]), "hi\ntable\n2 1 1 42 1 1 arg\nbye\nend\n", "{flags:?}");
    }
    ok("readelf", &["-aW", s(&d.join("exe"))]);
    let undefined = write("u.s", ".globl main\nmain: call nothere\ncall sqrt\n");
    let err = String::from_utf8_lossy(&run(VCC, &[s(&undefined)]).stderr).into_owned();
    assert!(err.contains("undefined reference to `nothere'"), "{err}");
    let twice = write("t.s", ".globl main\nmain: ret\n");
    let err = String::from_utf8_lossy(&run(VCC, &[s(&twice), s(&twice)]).stderr).into_owned();
    assert!(err.contains("multiple definition of `main'"), "{err}");
}

#[test]
fn preprocesses() {
    let d = dir("pp");
    std::fs::write(d.join("inc.h"), "#pragma once\nint from_header;\n").unwrap();
    let e = |src: &str| {
        let f = d.join("t.c");
        std::fs::write(&f, src).unwrap();
        let o = run(VCC, &["-E", "-DCMD=7", "-DFLAG", s(&f)]);
        if o.status.success() { String::from_utf8_lossy(&o.stdout).trim_end().to_string() } else { String::from_utf8_lossy(&o.stderr).trim_end().to_string() }
    };
    for (src, want) in [
        ("#define A 1 + B\n#define B A\nA", "1 + A"),
        ("#define F(x, y) x##y #x\nF(foo, bar)", "foobar \"foo\""),
        ("#define F(x) #x\nF(a  \"s\\n\" '\"')", "\"a \\\"s\\\\n\\\" '\\\"'\""),
        ("#define F(f, ...) p(f, ##__VA_ARGS__)\nF(1) F(1, 2, 3)", "p(1) p(1, 2, 3)"),
        ("#define F(f, ...) p(f __VA_OPT__(,) __VA_ARGS__)\nF(1) F(1, 2)", "p(1) p(1, 2)"),
        ("#define F(a...) g(a)\nF(1, 2)", "g(1, 2)"),
        // The example from the C standard.
        ("#define x 3\n#define f(a) f(x * (a))\n#undef x\n#define x 2\n#define g f\n#define z z[0]\n#define h g(~\n#define m(a) a(w)\n#define w 0,1\n#define t(a) a\nf(y+1) + f(f(z)) % t(t(g)(0) + t)(1);\ng(x+(3,4)-w) | h 5) & m\n(f)^m(m);", "f(2 * (y+1)) + f(2 * (f(2 * (z[0])))) % f(2 * (0)) + t(1);\nf(2 * (2+(3,4)-0,1)) | f(2 * (~ 5)) & f(2 * (0,1))^m(0,1);"),
        ("#define E\n#define P(a, b) a ## b\nP(E, x) P(, y) P(z, )", "Ex y z"),
        ("#define F(a) a\nF(\n1,\n2)", "macro `F' wants 1 argument(s), got 2"),
        ("#define F(a, b) a + b\nF(1,\n  (2, 3))\nF", "1 + (2, 3)\nF"),
        ("#if CMD == 7 && defined FLAG && !defined(NOPE) && 1/1 || 1/0\nyes\n#else\nno\n#endif", "yes"),
        ("#if -1 > 0u && 0x10 == 16 && 'a' == 97 && (2 ? 1 : 0) && ~0 == -1 && 1 << 3 == 8\nyes\n#endif", "yes"),
        ("#if 0\n#if 1\na\n#endif\ndon't\n#elif 1\nb\n#else\nc\n#endif", "b"),
        ("#include \"inc.h\"\n#include \"inc.h\"\nend", "int from_header;\nend"),
        ("#include <stdio.h>\n#include <errno.h>\nint x = EOF; int *p = &errno; FILE *f = stdout;", "END int x = (-1); int *p = &(*__errno_location ()); FILE *f = stdout;"),
        ("#include <limits.h>\n#include <stdbool.h>\nINT_MAX PATH_MAX true", "END 2147483647 4096 1"),
        ("a /* c\nc */ b // d\n\"/* s */\" \\\n  e", "a b\n\"/* s */\" e"),
        ("#define NEG -1\n-NEG +NEG", "- -1 +-1"),
        ("__LINE__\n__LINE__", "1\n2"),
        ("#if __has_include(<stdio.h>) && !__has_include(\"nope.h\")\nyes\n#endif", "yes"),
    ] {
        let got = e(src);
        if let Some(end) = want.strip_prefix("END ") { assert!(got.ends_with(end), "{got}") } else if want.starts_with("macro") { assert!(got.contains(want), "{got}") } else { assert_eq!(got, want, "for:\n{src}") }
    }
    assert!(e("#error stop here").contains("t.c:1: error: #error stop here"));
    assert!(e("#if 1\n").contains("unterminated #if"));
    assert!(e("#include \"nope.h\"").contains("nope.h: no such file"));
}

/// Our preprocessor has to survive the system's headers.
#[test]
fn reads_system_headers() {
    let f = dir("headers").join("t.c");
    let headers = "assert ctype errno fcntl fenv float inttypes limits locale math netdb poll pthread regex setjmp signal stdalign stdarg stdbool stddef stdint stdio stdlib stdnoreturn string strings time unistd wchar wctype sys/stat sys/types sys/socket sys/time sys/wait sys/mman sys/ioctl netinet/in arpa/inet termios dirent dlfcn";
    for h in headers.split(' ') {
        std::fs::write(&f, format!("#include <{h}.h>\nint x;\n")).unwrap();
        // No functions, so this never asks the model.
        ok(VCC, &["-c", s(&f), "-o", s(&f.with_extension("o"))]);
    }
}

//! The type checker and data layout, without the model.
use std::path::PathBuf;
use std::process::Command;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/frontend");

fn dir(test: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("frontend").join(test);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(dir: &PathBuf, cmd: &str, args: &[&str]) -> (bool, String, String) {
    let o = Command::new(cmd).args(args).current_dir(dir).output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

fn ok(dir: &PathBuf, cmd: &str, args: &[&str]) -> String {
    let (ok, out, err) = run(dir, cmd, args);
    assert!(ok, "{cmd} {args:?}\n{err}");
    out
}

const VCC: &str = env!("CARGO_BIN_EXE_vcc");

/// Global data must come out exactly as gcc lays it out.
#[test]
fn data_like_gcc() {
    let d = dir("data");
    let (data, check) = (format!("{DIR}/data.c"), format!("{DIR}/check.c"));
    ok(&d, "gcc", &["-w", "-c", &check, "-o", "check.o"]);
    ok(&d, "gcc", &["-w", "-c", &data, "-o", "gcc.o"]);
    ok(&d, VCC, &["-c", &data, "-o", "vcc.o"]);
    ok(&d, "gcc", &["check.o", "gcc.o", "-lm", "-o", "gcc.exe"]);
    ok(&d, VCC, &["check.o", "vcc.o", "-lm", "-o", "vcc.exe"]);
    let (want, got) = (ok(&d, "./gcc.exe", &[]), ok(&d, "./vcc.exe", &[]));
    for (g, w) in got.lines().zip(want.lines()) {
        assert_eq!(g, w, "(left: vcc, right: gcc)");
    }
}

/// `body` goes into a function after some declarations.
fn prompt(d: &PathBuf, body: &str) -> (bool, String, String) {
    let src = format!("#include <stdio.h>\n#include <stdlib.h>\nstruct s {{ int a; struct s *next; }}; struct t; const int fixed = 1; int arr[3]; void nothing(void);\nint f(int n, char *p, struct s s, struct s *q, struct t *o) {{\n{body}\nreturn 0; }}\n");
    std::fs::write(d.join("t.c"), src).unwrap();
    run(d, VCC, &["--prompts", "t.c"])
}

#[test]
fn rejects_bad_c() {
    let d = dir("errors");
    for (body, want) in [
        ("x = 1;", "`x' is not declared"),
        ("foo(1);", "function `foo' is not declared"),
        ("int y = 1", "expected `;' before `return'"),
        ("n = ;", "expected an expression"),
        ("q->b = 1;", "no member `b'"),
        ("n->a = 1;", "not a pointer"),
        ("n.a = 1;", "has no members"),
        ("n = s;", "cannot convert `struct s' to `int'"),
        ("s = n;", "cannot convert `int' to `struct s'"),
        ("p = n;", "cannot convert `int' to `char *'"),
        ("fixed = 2;", "const"),
        ("n + 1 = 2;", "cannot be assigned"),
        ("arr = 0;", "cannot be assigned"),
        ("&5;", "address"),
        ("s + 1;", "cannot combine"),
        ("p * 2;", "cannot combine"),
        ("n % 1.5;", "cannot combine"),
        ("abs();", "too few arguments"),
        ("abs(1, 2);", "too many arguments"),
        ("n(1);", "not a function"),
        ("break;", "outside of a loop"),
        ("goto nowhere;", "no label `nowhere'"),
        ("int n2; int n2;", "declared twice"),
        ("struct t v;", "incomplete"),
        ("o->x;", "incomplete"),
        ("*(void *)p;", "void pointer"),
        ("int v[n];", "variable-length"),
        ("typedef struct { long double f; } w; w v = { 1 }; void take(w); take(v);", "with a long double in it by value"),
        ("int v[2] = { 1, 2, 3 };", "too many initialisers"),
        ("struct s v = { .z = 1 };", "no member `z'"),
        ("if (s) n = 1;", "condition"),
        ("n = nothing();", "cannot convert `void'"),
        ("static int v = n;", "not a constant"),
        ("case 1: ;", "outside of a switch"),
        ("asm(\"nop\");", "inline assembly"),
        ("int v __attribute__((aligned(16)));", "`aligned' is not supported"),
        ("_Static_assert(sizeof(int) == 8, \"no\");", "static assertion failed"),
    ] {
        let (ok, _, err) = prompt(&d, body);
        assert!(!ok && err.contains(want), "{body}\nwanted: {want}\ngot: {err}");
        assert!(err.contains("t.c:"), "no position: {err}");
    }
}

#[test]
fn rejects_bad_old_style_definitions() {
    let d = dir("old");
    for (code, want) in [
        ("int f(a);", "need a function body"),
        ("int f(a) float a; { return 1; }", "float parameters"),
        ("int f(a) int b; { return 1; }", "not a parameter"),
        ("int f(a) int a, a; { return 1; }", "declared twice"),
        ("int f(a, int b) { return 1; }", "expected a parameter name"),
    ] {
        std::fs::write(d.join("t.c"), code).unwrap();
        let (ok, _, err) = run(&d, VCC, &["--prompts", "t.c"]);
        assert!(!ok && err.contains(want), "{code}\nwanted: {want}\ngot: {err}");
    }
}

#[test]
fn points_at_the_mistake() {
    let d = dir("caret");
    for (source, want) in [
        ("int f(void) {\n\treturn 1 + nope;\n}\n", "t.c:2: error: `nope' is not declared\n    return 1 + nope;\n               ^~~~\n"),
        ("#define M nope\nint f(void) { return M; }\n", "    int f(void) { return M; }\n"),
    ] {
        std::fs::write(d.join("t.c"), source).unwrap();
        let (ok, _, err) = run(&d, VCC, &["--prompts", "t.c"]);
        assert!(!ok && err.ends_with(want), "{err}");
    }
}

/// What the model would otherwise work out itself, and sometimes get wrong.
#[test]
fn hands_out_facts() {
    let d = dir("handed");
    let source = "struct v { int type; union { long num; struct { char *a, *b; }; char c[9]; }; };\n\
        double f(struct v *v) { return v->b ? -2.5 : 2.5 + -2.5; }\n\
        struct v *g(struct v *v) { return v + 1; }\n\
        enum { RED = 7, BLUE }; struct v made(int); int first(void) { return made(3).type; }\n\
        int h(int x) { switch (x) { case RED: return -(1)-1; case BLUE + 1: return x-(-(1)-1) + (1 << 4) * 2 + sizeof(struct v); } return 0; }\n";
    std::fs::write(d.join("t.c"), source).unwrap();
    let (ok, out, err) = run(&d, VCC, &["--prompts", "t.c"]);
    assert!(ok, "{err}");
    for (want, times) in [
        ("*(char **)(v + 16/*b*/) ? -2.5 : 2.5 + -2.5;", 0),
        ("*(void **)(v + 16/*b*/) ? -2.5 : 2.5 + -2.5;", 1),
        (": -2.5  (double)", 1),
        (": 2.5  (double)", 1),
        ("return v + 24;", 1),
        ("case 7:", 1),
        ("case 9:", 1),
        ("return -2;", 1),
        ("    made(tmp/*for the struct v*/, 3);\n    return *(int *)(tmp + 0/*type*/);\n", 1),
        ("return (int)((unsigned long)(x - -2 + 32) + 24ul);", 1),
        ("return (int)((*(unsigned int *)v & 0x7u) >> 1", 0),
    ] {
        assert_eq!(out.matches(want).count(), times, "{want}\n{out}");
    }
}

/// Valid code that is easy to get wrong.
#[test]
fn accepts_good_c() {
    let d = dir("good");
    for body in [
        "p = 0; p = malloc(5); void *v = p; int *i = v; i += n; i[-1] = *i++; return i - (int *)v;",
        "for (int i = 0, *j = &i; i < 3; i++, ++*j) { if (i) continue; else break; }",
        "switch (n) { case 1: case 2: n = 3; break; default: { int k = 'a'; n = k; } }",
        "do n--; while (n > 0); again: if (n++ < 5) goto again;",
        "int (*fp)(const char *) = puts; fp(\"x\"); (*fp)(\"y\"); (**fp)(p);",
        "struct s v = { 1, &s }, w = v, *l = n ? q : NULL; w = *l; v = (struct s){ .a = 2 }; q->next->next->a += v.a;",
        "typedef int num; num a = 1; { typedef char num; num b = 2; a = b; } a = sizeof(num[4]);",
        "int g[2][3] = { { 1 }, { 2, 3 } }; int (*row)[3] = g; n = row[1][2] + (*row)[0] + *g[1];",
        "char buf[] = \"abc\", *w[] = { \"a\", buf }; n = sizeof buf + (int)sizeof w / 8;",
        "unsigned x = 5; x <<= 2; x ^= ~0u; n = x > 3 && !x || (x & 1) == 0 ? -1 : +1; double z = n / 2.0; z += 1; n = z;",
        "extern int elsewhere; int abs(int); static int calls = 3; n = abs(elsewhere) + calls++;",
        "enum { A, B } e = B; n = e == A ? A : (e, B); const char *c = __func__; c++;",
        "FILE *out = stderr; fprintf(out, \"%d\" \"\\n\", n); if (feof(stdin)) exit(EXIT_FAILURE); return (n);",
        "n = ({ int t = n; t * 2; }); struct { int a : 3; unsigned b : 2; } bf = { 1, 2 }; bf.a = bf.b;",
        "long double wide(double); double z = n; n = sizeof z == 8 ? z != z : wide(z) != 0;",
        "struct s; struct s { char c; } inner = { 'c' }; n = inner.c; long long ll = 1ull << 40; n = ll >> 38;",
    ] {
        let (ok, _, err) = prompt(&d, body);
        assert!(ok && !err.contains("warning"), "{body}\n{err}");
    }
}

#[test]
fn prompts_hold_the_facts() {
    let d = dir("facts");
    std::fs::write(
        d.join("t.c"),
        "#include <sys/stat.h>\n#include <stdio.h>\nstatic int unused(void) { return 1; }\nstatic inline int helper(float f) { static int count; return count += f * 2.5; }\nstruct two { double d; int i; };\nstruct two pass(struct two t, double x, long y) { return t; }\nint main(void) { struct stat st; stat(\"/\", &st); printf(\"%ld\\n\", (long)st.st_size); return helper(1); }\n",
    )
    .unwrap();
    let p = ok(&d, VCC, &["--prompts", "t.c"]);
    assert!(!p.contains("unused") && !p.contains("#include"), "{p}");
    for want in [
        "*(long *)(st + 48/*st_size*/)",
        ".Lstr1: \"%ld\\n\"  (5 bytes)",
        ".Lflt0: 2.5  (double)",
        "(int)((double)count.",
        "%xmm0 = *(double *)t, %rax = *(long *)(t + 8); return;/*struct two*/",
        "f: in %xmm0",
        "t: in %xmm0 and %rdi",
        "movsd %xmm0, -16(%rbp)\n    movq %rdi, -8(%rbp)\n    movsd %xmm1, -24(%rbp)\n    movq %rsi, -32(%rbp)",
        "x: in %xmm1",
        "y: in %rsi",
        "returns bytes 0 to 7 in %xmm0, bytes 8 to 15 in %rax",
        "int printf(void *, ...);",
        "-16(%rbp): char t[16]\n",
        "-24(%rbp): double x\n",
        "-144(%rbp): char st[144]\n",
        "    -96(%rbp): st + 48\n",
    ] {
        assert!(p.contains(want), "missing {want}\n{p}");
    }
}

/// The low-level C is still C: compiled by gcc it does the same as the original.
#[test]
fn low_level_c_means_the_same() {
    let d = dir("low");
    let tests = PathBuf::from(DIR).parent().unwrap().to_path_buf();
    let programs = ["hello", "mandelbrot", "floats", "brainfuck", "lists", "mix", "numbers", "sort", "bits", "calc", "chess", "lisp"];
    let mut jobs: Vec<_> = ["low", "ld"].iter().map(|p| (p.to_string(), format!("{DIR}/{p}.c"))).collect();
    jobs.extend(programs.iter().map(|p| (p.to_string(), tests.join(format!("{p}.c")).display().to_string())));
    std::thread::scope(|s| {
        for (name, source) in &jobs {
            let d = &d;
            s.spawn(move || {
                let (low, a, b) = (format!("{name}.low.c"), format!("{name}.gcc"), format!("./{name}.low"));
                std::fs::write(d.join(&low), ok(d, VCC, &["--low", source])).unwrap();
                let flags = "-O1 -std=gnu17 -w -fpermissive -fno-builtin -fno-strict-aliasing -fwrapv -fno-pie -no-pie";
                let args: Vec<&str> = flags.split(' ').chain([low.as_str(), "-lm", "-o", &b]).collect();
                ok(d, "gcc", &args);
                ok(d, "gcc", &["-O1", "-std=gnu17", "-fpermissive", "-w", "-fwrapv", source, "-lm", "-o", &a]);
                assert_eq!(run(d, &b, &[]), run(d, &format!("./{a}"), &[]), "{name}: left with, right without low-level C");
            });
        }
    });
}

//! The retry loop and --test, against a fake model that plays back fixed replies.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;

struct Run {
    stdout: String,
    ok: bool,
    stderr: String,
    /// Request bodies the model received.
    asked: Vec<String>,
    dir: PathBuf,
}

/// Run vcc on `main.c` in a fresh directory; the fake model gives one reply per call.
fn vcc(name: &str, args: &[&str], replies: &[&str]) -> Run {
    vcc_on("int puts(const char *); int counter;\nint main(void) { if (0) puts(\"\"); return counter; }\n", name, args, replies)
}

fn vcc_on(source: &str, name: &str, args: &[&str], replies: &[&str]) -> Run {
    vcc_with(source, name, args, replies, &[])
}

fn vcc_with(source: &str, name: &str, args: &[&str], replies: &[&str], env: &[(&str, &str)]) -> Run {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("retry").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.c"), source).unwrap();
    std::fs::write(dir.join(".env"), "# keys\nOPENROUTER_API_KEY=fake-key\nexport ANTHROPIC_API_KEY='fake-key'\n").unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let replies: Vec<String> = replies.iter().map(|r| r.to_string()).collect();
    let (send, asked) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for reply in replies {
            let mut c = BufReader::new(server.accept().unwrap().0);
            let mut len = 0;
            loop {
                let mut l = String::new();
                c.read_line(&mut l).unwrap();
                if let Some(n) = l.to_lowercase().strip_prefix("content-length:") {
                    len = n.trim().parse().unwrap();
                }
                if l.trim().is_empty() {
                    break;
                }
            }
            let mut body = vec![0; len];
            c.read_exact(&mut body).unwrap();
            let body_seen = body.clone();
            send.send(String::from_utf8(body).unwrap()).unwrap();
            let text = reply.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n");
            let reason = if reply == CUT_OFF { "length" } else if reply == REFUSAL { "refusal" } else { "stop" };
            let json = format!("{{\"choices\":[{{\"message\":{{\"content\":\"{text}\"}},\"finish_reason\":\"{reason}\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5,\"cost\":0.25}}}}");
            let claude = serde_json::from_slice::<serde_json::Value>(&body_seen).unwrap()["model"].as_str().unwrap().starts_with("claude-");
            let json = if claude {
                let reason = if reply == CUT_OFF { "max_tokens" } else if reply == REFUSAL { "refusal" } else { "end_turn" };
                format!("{{\"content\":[{{\"type\":\"thinking\",\"thinking\":\"Hmm.\",\"signature\":\"x\"}},{{\"type\":\"text\",\"text\":\"{text}\"}}],\"stop_reason\":\"{reason}\",\"usage\":{{\"input_tokens\":10000,\"output_tokens\":2000}}}}")
            } else {
                json
            };
            let status = if reply == BUSY { "429 Too Many Requests" } else { "200 OK" };
            write!(c.get_mut(), "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}", json.len()).unwrap();
        }
    });
    let o = Command::new(env!("CARGO_BIN_EXE_vcc"))
        .args(["main.c", "-o", "prog"])
        .args((!name.starts_with("proofread")).then_some("--yolo"))
        .args(args)
        .current_dir(&dir)
        .env("VCC_API", url)
        .env("VCC_HOME", &dir)
        .env("VCC_PATIENCE", "1")
        .env("SECRET", "hunter2")
        .env_remove("VCC_LOG")
        .env_remove("VCC_PROOFREADER")
        .envs(env.iter().copied())
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .output()
        .unwrap();
    Run { stdout: String::from_utf8_lossy(&o.stdout).into_owned(), ok: o.status.success(), stderr: String::from_utf8_lossy(&o.stderr).into_owned(), asked: asked.try_iter().collect(), dir }
}

fn returns(n: i32) -> String {
    format!(".Lbody: movl ${n}, %eax\n jmp .Lreturn\n")
}
/// The fake server stops this answer for its length.
const CUT_OFF: &str = ".Lbody: mov";
/// The fake server turns this request away.
const BUSY: &str = "busy";

const REFUSAL: &str = "no";
const HELLO: &str = ".Lbody:\n movl $text, %edi\n call puts\n xorl %eax, %eax\n.section .rodata\ntext: .string \"hi\"\n";

#[test]
fn assembler_errors_go_back() {
    let r = vcc("label", &[], &["xorl %eax, %eax\n jmp .Lreturn\n"]);
    assert!(r.ok, "a missing first label is added: {}", r.stderr);
    let r = vcc("asm", &[], &[".Lbody: frob %rax\n", &format!("```asm\n{}```", returns(0))]);
    assert!(r.ok, "{}", r.stderr);
    assert!(r.asked[1].contains("unknown instruction `frob'"));
    assert_eq!(r.asked.len(), 2);
    assert!(r.stderr.contains("for $0.50") && r.stderr.contains("2 model calls") && !r.stderr.contains('\x1b'), "{}", r.stderr);
}

#[test]
fn asks_claude() {
    let r = vcc("claude", &["--model", "claude-haiku-5-5", "--chat"], &["frob", CUT_OFF, &returns(0)]);
    assert!(r.ok && r.asked.len() == 3, "{}", r.stderr);
    let q: Vec<serde_json::Value> = r.asked.iter().map(|a| serde_json::from_str(a).unwrap()).collect();
    assert!(q[0]["system"][0]["cache_control"]["type"] == "ephemeral" && q[0]["system"][0]["text"].as_str().unwrap().len() > 100 && q[0]["messages"].as_array().unwrap().iter().all(|m| m["role"] != "system"));
    assert!(q[0]["output_config"]["effort"] == "low" && q[2]["max_tokens"].as_u64() > q[1]["max_tokens"].as_u64());
    // Three calls of 10,000 tokens in and 2,000 out.
    assert!(r.stderr.contains("for $0.006") && format!("{}{}", r.stdout, r.stderr).contains("Hmm."), "{}{}", r.stdout, r.stderr);
    let r = vcc("claude-unknown", &["--model", "claude-nope"], &[]);
    assert!(!r.ok && r.stderr.contains("no price known for claude-nope"), "{}", r.stderr);
}

#[test]
fn proofreads() {
    let r = vcc("proofread", &[], &[&returns(1), "line 1: returns 1, not 0", &returns(0), "Correct."]);
    assert!(r.ok && r.asked.len() == 4, "{}", r.stderr);
    assert!(r.asked[1].contains("Proofread") && r.asked[1].contains("movl $1"));
    assert!(r.asked[2].contains("returns 1, not 0") && !r.asked[3].contains("returns 1, not 0"));
    assert!(r.stderr.contains("4 model calls"), "{}", r.stderr);
    assert!(Command::new(r.dir.join("prog")).status().unwrap().success());
    // Broken corrections do not replace code that only a proofreader doubts.
    let bad = ".Lbody: frob\n";
    let r = vcc("proofread-stubborn", &[], &[&returns(0), "wrong", bad, bad, bad]);
    assert!(r.ok && r.asked.len() == 5, "{}", r.stderr);
}

#[test]
fn lets_another_model_proofread() {
    let r = vcc("proofread-other", &["--proofreader", "claude-sonnet-5-6"], &[&returns(1), "line 1: returns 1, not 0", &returns(0), "correct"]);
    assert!(r.ok && r.asked.len() == 4, "{}", r.stderr);
    let models: Vec<bool> = r.asked.iter().map(|a| serde_json::from_str::<serde_json::Value>(a).unwrap()["model"] == "claude-sonnet-5-6").collect();
    assert_eq!(models, [false, true, false, true]);
    assert!(r.asked[1].contains("medium") && !r.asked[2].contains("medium"));
    // Twice 0.25 and twice 10,000 tokens in and 2,000 out.
    assert!(r.stderr.contains("for $0.58"), "{}", r.stderr);
    // Two corrections are enough: then it writes the function itself, and that is proofread too.
    let r = vcc("proofread-takes-over", &["--proofreader", "claude-sonnet-5-6", "--json"], &[&returns(1), "returns 1", &returns(2), "returns 2", &returns(0), "correct"]);
    assert!(r.ok && r.asked.len() == 6, "{:?}\n{}", r.asked, r.stderr);
    assert!(r.asked[4].contains("claude-sonnet-5-6") && !r.asked[4].contains("returns 2"), "{}", r.asked[4]);
    // Also when nothing useful comes back after an objection, rather than keeping the wrong code.
    let bad = ".Lbody: frob\n";
    let r = vcc("proofread-gives-up", &["--proofreader", "claude-sonnet-5-6"], &[&returns(1), "returns 1", bad, bad, bad, bad, &returns(0), "correct"]);
    assert!(r.ok && r.asked.len() == 8 && r.asked[6].contains("claude-sonnet-5-6"), "{:?}\n{}", r.asked, r.stderr);
    let r = vcc("proofread-unknown", &["--proofreader", "claude-nope"], &[]);
    assert!(!r.ok && r.stderr.contains("no price known for claude-nope"), "{}", r.stderr);
}

#[test]
fn asks_again_when_cut_off() {
    let r = vcc("cutoff", &[], &[CUT_OFF, "", &returns(0)]);
    assert!(r.ok && r.asked.len() == 3, "{}", r.stderr);
    let limit = |i: usize| serde_json::from_str::<serde_json::Value>(&r.asked[i]).unwrap()["max_tokens"].as_u64().unwrap();
    // Six lines of C.
    assert_eq!((limit(0), limit(1), limit(2)), (11_000, 44_000, 44_000));
    let r = vcc("cutoff-giveup", &[], &[CUT_OFF; 4]);
    assert!(!r.ok && r.stderr.contains("ran out of output tokens"), "{}", r.stderr);
}

#[test]
fn waits_when_the_api_is_busy() {
    let r = vcc("busy", &[], &[BUSY, &returns(0)]);
    assert!(r.ok && r.asked.len() == 2 && r.stderr.contains("1 model call "), "{}", r.stderr);
}

#[test]
fn logs() {
    let run = |filter: &str| {
        let r = vcc_with("int main(void) { return 0; }\n", "proofread-log", &["--json"], &["frob", &returns(1), "wrong", &returns(0), "correct"], &[("VCC_LOG", filter)]);
        assert!(r.ok && serde_json::from_str::<serde_json::Value>(&r.stdout).is_ok(), "{}", r.stderr);
        r.stderr
    };
    assert_eq!(run(""), "");
    let info = run("info");
    for want in ["build:function{name=\"main\"}:write{attempt=1}: ", "the assembler objects", "the proofreader objects", ":proofread: ", "answered", "tokens_out=5", "done calls=5 cost=1.25", "finished ok=true"] {
        assert!(info.contains(want), "missing {want}\n{info}");
    }
    assert!(!info.contains("asking waited"));
    let all = run("trace");
    assert!(all.contains("asking waited") && all.contains("question:\n") && all.contains("answer:\n") && !all.contains("fake-key"), "{all}");
    assert!(!run("vcc::job=debug").contains("answered") && run("a=b=c").contains("VCC_LOG=a=b=c"));
}

/// Accesses that do not fit the variables in the stack frame, and variables of its own.
#[test]
fn guards_the_frame() {
    let source = "int get(int *); int main(void) { int a = 1, b = 2; char c[5]; long l = 3; float f = 1; get(&a); get(&b); get((int *)c); get((int *)&l); return f; }\n";
    // a is at -4, b at -8, c at -13, l at -24, f at -28; free from -40.
    let r = vcc_on(source, "frame", &["--prompts"], &[]);
    for place in ["-4(%rbp): int a", "-8(%rbp): int b", "-13(%rbp): char c[5]", "-24(%rbp): long l", "-28(%rbp): float f", "-40(%rbp), -48"] {
        assert!(r.stdout.contains(place), "{place}\n{}", r.stdout);
    }
    let code = |line: &str| format!("{line}\n{}", returns(0).replace(".Lbody: ", ""));
    let good = ["movq %rax, -24(%rbp)", "movl $0, -20(%rbp)", "movb %al, -9(%rbp)", "movq -13(%rbp), %rax", "movaps %xmm0, -64(%rbp)", "cvtss2sd -28(%rbp), %xmm0", "movslq -4(%rbp), %rax", "movzbl -4(%rbp), %eax", "addl %eax, -8(%rbp)", "shll %cl, -4(%rbp)", "leaq -8(%rbp), %rdi", "movq %rax, -40(%rbp)", ".La: movl %eax, -4(%rbp)"];
    let r = vcc_on(source, "frame-good", &["-c"], &[&code(&good.join("\n"))]);
    assert!(r.ok && r.asked.len() == 1, "{}", r.stderr);
    for bad in ["movq %rax, -8(%rbp)", "movq -4(%rbp), %rax", "movl %eax, -10(%rbp)", "movsd %xmm0, -28(%rbp)", "movq $0, -28(%rbp)", ".La: movq %rax, -32(%rbp)", "cmpq $0, -8(%rbp)", ".comm mine, 8"] {
        let r = vcc_on(source, "frame-bad", &["-c"], &[&code(bad), &returns(0)]);
        assert!(r.ok && r.asked.len() == 2, "{bad}: {}", r.stderr);
        assert!(r.asked[1].contains(if bad.starts_with(".comm") { "must not define variables" } else { "this access is not within" }), "{bad}: {}", r.asked[1]);
    }
}

/// A step of a pointer in memory must not look like a step of what it points to.
#[test]
fn steps_the_pointer() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("retry").join("step");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.c"), "struct s { long n; char *p; };\nint f(struct s *z) { return *z->p++; }\nint g(char **s) { return *--*s; }\n").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_vcc")).args(["--prompts", "main.c"]).current_dir(&dir).output().unwrap();
    let out = String::from_utf8(o.stdout).unwrap();
    assert!(!out.contains("++") && !out.contains("--*") && out.contains("+= 1) - 1") && out.contains("-= 1)"), "{out}");
}

/// All of it: closing a connection with something unread can lose the answer.
fn read_request(c: &mut impl BufRead) {
    let mut len = 0;
    loop {
        let mut l = String::new();
        if c.read_line(&mut l).unwrap_or(0) == 0 || l.trim().is_empty() {
            break;
        }
        if let Some(n) = l.to_lowercase().strip_prefix("content-length:") {
            len = n.trim().parse().unwrap();
        }
    }
    c.read_exact(&mut vec![0; len]).unwrap();
}

/// Answers in pieces, from both kinds of API; broken and silent ones are asked for again.
#[test]
fn streams() {
    let openrouter = ": PROCESSING\n\ndata: {\"choices\":[{\"delta\":{\"reasoning\":\"Hmm.\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"xorl %eax, \"}}]}\n\n";
    let rest = "data: {\"choices\":[{\"delta\":{\"content\":\"%eax\\n jmp .Lreturn\"},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3,\"cost\":0.25}}\n\ndata: [DONE]\n\n";
    let claude = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":9000,\"cache_read_input_tokens\":1000,\"cache_creation_input_tokens\":0,\"output_tokens\":1}}}\n\ndata: {\"type\":\"ping\"}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"xorl %eax, %eax\\n jmp .Lreturn\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2000}}\n\n";
    let overloaded = "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n";
    let whole = format!("{openrouter}{rest}");
    for (name, model, answers, want) in [
        ("whole", "some/model", vec![(whole.as_str(), 0)], "7 tokens in, 3 out"),
        ("broken", "some/model", vec![(openrouter, 0), (&whole, 0)], "for $0.25"),
        ("silent", "some/model", vec![(openrouter, 4), (&whole, 0)], "for $0.25"),
        ("empty", "some/model", vec![("", 0), (&whole, 0)], "for $0.25"),
        ("claude", "claude-haiku-5-5", vec![(overloaded, 0), (claude, 0)], "for $0.00191"),
    ] {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("retry").join(format!("stream-{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.c"), "int main(void) { return 0; }\n").unwrap();
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let answers: Vec<(String, u64)> = answers.into_iter().map(|(a, s)| (a.to_string(), s)).collect();
        std::thread::spawn(move || {
            for (answer, silence) in answers {
                let mut c = server.accept().unwrap().0;
                std::thread::spawn(move || {
                    read_request(&mut BufReader::new(&c));
                    write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{answer}").unwrap();
                    std::thread::sleep(std::time::Duration::from_secs(silence));
                });
            }
        });
        let o = Command::new(env!("CARGO_BIN_EXE_vcc")).args(["main.c", "-o", "prog", "--yolo", "--model", model]).current_dir(&dir).env("VCC_API", url).env("VCC_PATIENCE", "1").env("VCC_SILENCE", "1").env("OPENROUTER_API_KEY", "fake").env("ANTHROPIC_API_KEY", "fake").output().unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.success() && err.contains(want), "{name}: {err}");
    }
}

/// A provider that takes two calls at once, and a program with many functions.
#[test]
fn finds_the_providers_limit() {
    use std::sync::{atomic::{AtomicUsize, Ordering::SeqCst}, Arc};
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("retry").join("limit");
    std::fs::create_dir_all(&dir).unwrap();
    let many: String = (0..40).map(|i| format!("int f{i}(void) {{ return 0; }}\n")).collect();
    std::fs::write(dir.join("main.c"), many + "int main(void) { return 0; }\n").unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let (running, refused) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let count = refused.clone();
    std::thread::spawn(move || {
        for c in server.incoming() {
            let (running, refused) = (running.clone(), count.clone());
            std::thread::spawn(move || {
                let mut c = BufReader::new(c.unwrap());
                read_request(&mut c);
                let ok = running.fetch_add(1, SeqCst) < 2;
                if ok {
                    std::thread::sleep(std::time::Duration::from_millis(60));
                } else {
                    refused.fetch_add(1, SeqCst);
                }
                running.fetch_sub(1, SeqCst);
                let (status, json) = if ok {
                    ("200 OK", r#"{"choices":[{"message":{"content":"xorl %eax, %eax\n jmp .Lreturn"},"finish_reason":"stop"}],"usage":{}}"#)
                } else {
                    ("429 Too Many Requests", r#"{"error":{"message":"too many"}}"#)
                };
                write!(c.get_mut(), "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}", json.len()).unwrap();
            });
        }
    });
    // Waiting once is allowed, and all of it takes longer than that.
    let o = Command::new(env!("CARGO_BIN_EXE_vcc")).args(["main.c", "-o", "prog", "--yolo"]).current_dir(&dir).env("VCC_API", url).env("VCC_PATIENCE", "1").env("OPENROUTER_API_KEY", "fake").output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(refused.load(SeqCst) < 200, "{refused:?}");
}

#[test]
fn reports_as_json() {
    let r = vcc("json", &["--json", "-O2"], &[&returns(0)]);
    assert!(r.ok && r.stderr.is_empty(), "{}", r.stderr);
    for want in ["\"ok\": true", "\"cost\": 0.25", "\"name\": \"main\"", "\"prog\"", "\"optimisation\": \"-O2\""] {
        assert!(r.stdout.contains(want), "{want} is not in {}", r.stdout);
    }
    assert!(r.asked[0].contains("Optimisation level: -O2"));
    let r = vcc_on("int main(void) {\n return x; }", "json-error", &["--json"], &[]);
    assert!(!r.ok && r.stderr.is_empty() && r.stdout.contains("\"line\": 2") && r.stdout.contains("\"file\": \"main.c\""), "{}", r.stdout);
}

#[test]
fn failed_tests_go_back() {
    let r = vcc("test", &["--test", "$PROG > /tmp/out; echo got $?; [ \"$(cat /tmp/out)\" = hi ]"], &[&returns(7), HELLO]);
    assert!(r.ok, "{}", r.stderr);
    assert_eq!(r.asked.len(), 2);
    assert!(r.asked[1].contains("got 7") && r.asked[1].contains("exited with code 1"), "{}", r.asked[1]);
    assert_eq!(Command::new(r.dir.join("prog")).output().unwrap().stdout, b"hi\n");
}

#[test]
fn gives_up_without_writing_a_program() {
    let r = vcc("giveup", &["--cache", "--test", "$PROG"], &[&returns(1), &returns(2), &returns(3), &returns(4)]);
    assert!(!r.ok && r.stderr.contains("still fails after 3 rounds"), "{}", r.stderr);
    assert!(!r.dir.join("prog").exists() && std::fs::read_dir(r.dir.join("cache")).is_err());
    let r = vcc("stands", &["--test", "$PROG"], &[&returns(1), "unchanged"]);
    assert!(!r.ok && r.stderr.contains("stands by every function"), "{}", r.stderr);
    let r = vcc("blames", &["--test", "$PROG"], &[&returns(1), "error: main returns 1"]);
    assert!(!r.ok && r.stderr.contains("blames the C source: main returns 1"), "{}", r.stderr);
    let bad = ".Lbody: frob\n";
    let r = vcc("asm-giveup", &[], &[bad; 8]);
    assert!(!r.ok && r.asked.len() == 8 && r.stderr.contains("after 4 attempts"), "{}", r.stderr);
}

#[test]
fn starts_over_when_stuck() {
    let bad = ".Lbody: frob\n";
    let good = returns(0);
    let r = vcc("stuck", &[], &[bad, bad, bad, bad, &good]);
    assert!(r.ok && r.asked[3].contains("frob") && !r.asked[4].contains("frob"), "{}", r.stderr);
}

#[test]
fn asks_the_fallback_model_after_a_refusal() {
    // Here the other way round: the fake Claude refuses, or the fake OpenRouter does.
    for (model, fallback) in [("claude-haiku-5-5", "some/model"), ("some/model", "claude-haiku-5-5")] {
        let args = ["--model", model, "--fallback", fallback];
        let r = vcc("refused", &args, &[REFUSAL, "frob", &returns(0)]);
        let models: Vec<bool> = r.asked.iter().map(|a| serde_json::from_str::<serde_json::Value>(a).unwrap()["model"] == fallback).collect();
        assert!(r.ok && models == [false, true, true], "{models:?} {}", r.stderr);
        let r = vcc("refused-twice", &args, &[REFUSAL, REFUSAL]);
        assert!(!r.ok && r.asked.len() == 2 && r.stderr.contains("refuses to compile"), "{}", r.stderr);
    }
    // Still proofread, by the one who was asked to.
    let r = vcc("proofread-refused", &["--fallback", "some/model", "--proofreader", "claude-sonnet-5-6"], &[REFUSAL, &returns(0), "correct"]);
    assert!(r.ok && r.asked.len() == 3 && r.asked[2].contains("claude-sonnet-5-6"), "{}", r.stderr);
    let r = vcc("refused-alone", &[], &[REFUSAL]);
    assert!(!r.ok && r.asked.len() == 1 && r.stderr.contains("refuses to compile"), "{}", r.stderr);
}

/// Answers that did not fit leave the proofreader something to do.
#[test]
fn proofreads_late_answers() {
    let r = vcc("proofread-late", &[], &[CUT_OFF, CUT_OFF, CUT_OFF, &returns(1), "returns 1, not 0", &returns(0), "correct"]);
    assert!(r.ok && r.asked.len() == 7, "{}", r.stderr);
    assert!(Command::new(r.dir.join("prog")).status().unwrap().success());
    // 11,000 tokens, 44,000, 128,000, and then the same without thinking, but not for the proofreader.
    let q: Vec<serde_json::Value> = r.asked.iter().map(|a| serde_json::from_str(a).unwrap()).collect();
    let limits: Vec<u64> = q.iter().map(|q| q["max_tokens"].as_u64().unwrap()).collect();
    assert_eq!(limits[..4], [11_000, 44_000, 128_000, 128_000]);
    assert!(q[2]["reasoning"] == q[0]["reasoning"] && q[3]["reasoning"] != q[0]["reasoning"] && q[4]["reasoning"] == q[0]["reasoning"], "{} {}", q[0]["reasoning"], q[3]["reasoning"]);
}

/// One function that fails does not make the others cost again.
#[test]
fn keeps_good_functions_of_failed_builds() {
    let source = "int f(void) { return 1; }\n";
    let r = vcc_on(source, "keep", &["-c", "--cache"], &[&returns(1)]);
    assert!(r.ok, "{}", r.stderr);
    let entries = |r: &Run| std::fs::read_dir(r.dir.join("cache")).map_or(0, |d| d.count());
    assert_eq!(entries(&r), 1);
    // f and main ask in any order; the bad answer fits neither.
    let r = vcc_on("int f(void) { return 1; }\nint g(void) { return 1; }\n", "keep-failed", &["-c", "--cache"], &[&returns(1), CUT_OFF, CUT_OFF, CUT_OFF, CUT_OFF]);
    assert!(!r.ok && entries(&r) == 1, "{} {}", entries(&r), r.stderr);
}

/// Slips that have a single right answer cost no second call.
#[test]
fn tidies_answers() {
    let source = "int get(int *); int other; int main(void) { int a = 1; get(&a); return a + other; }\n";
    let answer = "At -O0, keep a in its place:\n\n.Lbody:\n movl $1, a(%rip)\n leaq a(%rip), %rdi\n call get\n movl a(%rip), %eax\n addl other(%rip), %eax\n jmp .Lreturn\n";
    let r = vcc_on(source, "tidy", &["-S"], &[answer]);
    assert!(r.ok && r.asked.len() == 1, "{}", r.stderr);
    let out = std::fs::read_to_string(r.dir.join("prog")).unwrap();
    assert!(out.contains("movl $1, -4(%rbp)") && out.contains("leaq -4(%rbp), %rdi") && out.contains("addl other(%rip)") && !out.contains(" a(%rip)"), "{out}");
}

#[test]
fn reports_crashes_and_hangs() {
    let r = vcc("crash", &["--test", "$PROG"], &[".Lbody: movl 0, %eax\n", "error: the source is wrong"]);
    assert!(r.asked[1].contains("SIGSEGV"), "{}", r.asked[1]);
    assert!(!r.ok && r.stderr.contains("the source is wrong"));
    let r = vcc("hang", &["--test", "$PROG"], &[".Lbody: jmp .Lbody\n", &returns(0)]);
    assert!(r.ok && (r.asked[1].contains("did not finish") || r.asked[1].contains("signal")), "{}", r.asked[1]);
}

#[test]
fn limits_output() {
    let flood = ".Lbody:\n1: movl $text, %edi\n call puts\n jmp 1b\n.section .rodata\ntext: .string \"spam spam spam spam\"\n";
    let r = vcc("flood", &["--test", "$PROG"], &[flood, &returns(0)]);
    assert!(r.ok, "{}", r.stderr);
    assert!(r.asked[1].len() < 20_000 && r.asked[1].contains("[...]"));
}

/// The sandbox: no key, no environment, no home, no network, nothing writable but /tmp.
#[test]
fn sandboxed() {
    let probe = "cat .env; echo \"env[$SECRET]\"; ls /home /root 2>/dev/null; touch here && echo WRITABLE; echo x > /tmp/f && echo tmp-ok; cat main.c; tail -n +3 /proc/net/dev; false";
    let r = vcc("sandbox", &["--test", probe], &[&returns(0), "error: done"]);
    // Only what came after the command itself, which is quoted in the report.
    let seen = r.asked[1].rsplit("false\\n").next().unwrap().split("The test exited").next().unwrap();
    assert!(!seen.contains("fake-key") && seen.contains("env[]") && !seen.contains("WRITABLE"), "{seen}");
    assert!(seen.contains("tmp-ok") && seen.contains("int counter;"), "{seen}");
    assert!(!seen.contains("eth") && !seen.contains("enp") && !seen.contains("wl"), "{seen}");
}

#[test]
fn refuses_to_expose_the_home_directory() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("retry").join("home");
    std::fs::create_dir_all(dir.join("user")).unwrap();
    std::fs::write(dir.join("t.s"), ".globl main\nmain: xorl %eax, %eax\n ret\n").unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_vcc")).args(["t.s", "--test", "$PROG"]).current_dir(&dir).env("HOME", dir.join("user")).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("home directory"));
}

/// Answers that assemble but reach outside their function.
#[test]
fn keeps_functions_in_bounds() {
    for (n, (bad, want)) in [
        ("nop\n.Lbody: nop\n", "must start with the label .Lbody:"),
        (".Lbody: subq $16, %rsp\n", "stack frame are already written"),
        (".Lbody: call nowhere\n", "`nowhere' is not defined anywhere"),
        (".Lbody: main: nop\n", "entry, exit and stack frame are already written"),
        (".Lbody: nop\n ret\n", "leave with jmp .Lreturn"),
        (".Lbody: pushq %rax\n", "already written"),
        (".Lbody: movl $1, %r12d\n", "callee-saved"),
        (".Lbody: movl -8, %eax\n", "-8 is an address without a register"),
        (".Lbody: nop\n .data\nx: .long 1\n", "must not define variables"),
        (".Lbody: nop\ncounter: nop\n", "`counter' exists already"),
        (".Lbody: nop\n .globl other\n .section .rodata\nx: .long y\n", "`y' is not defined anywhere"),
    ]
    .into_iter()
    .enumerate()
    {
        let r = vcc(&format!("bounds{n}"), &[], &[bad, &returns(0)]);
        assert!(r.ok && r.asked[1].contains(want), "{want}: {:?}\n{}", r.asked, r.stderr);
    }
}

#[test]
fn remembers_functions() {
    // Without --cache nothing is kept.
    let r = vcc("no-cache", &[], &[&returns(3)]);
    assert!(r.ok && !r.dir.join("cache").exists(), "{}", r.stderr);
    let r = vcc("cache", &["--cache"], &[&returns(3)]);
    assert!(r.ok, "{}", r.stderr);
    let again = |args: &[&str]| {
        let o = Command::new(env!("CARGO_BIN_EXE_vcc")).args(["main.c", "-o", "prog2", "--yolo"]).args(args).current_dir(&r.dir).env("VCC_API", "http://127.0.0.1:1/").env("VCC_PATIENCE", "0").env("VCC_HOME", &r.dir).env_remove("OPENROUTER_API_KEY").output().unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stderr).into_owned())
    };
    let (ok, err) = again(&["--cache"]);
    assert!(ok && err.contains("1 function (1 cached) in") && err.contains("for $0\n") && !err.contains("model call"), "{err}");
    assert_eq!(Command::new(r.dir.join("prog2")).status().unwrap().code(), Some(3));
    // Nor is anything reused without it, or with other options.
    assert!(!again(&[]).0);
    assert!(!again(&["--cache", "--effort", "high"]).0);
    // Passing a test keeps the entry, failing one throws it out.
    assert!(again(&["--cache", "--test", "$PROG; [ $? = 3 ]"]).0 && again(&["--cache"]).0);
    assert!(!again(&["--cache", "--test", "$PROG"]).0);
    assert!(!again(&["--cache"]).0);
}

/// The frame, parameter stores and exits vcc writes itself, called from code by gcc.
/// The stand-in body finds everything where the prompt says it is.
#[test]
fn frames_fit_the_abi() {
    const TYPES: &str = "#include <stdarg.h>\nstruct ints { long a; char b; }; struct mixed { double a; int b; }; struct fl { float a, b, c; }; struct tiny { char a[3]; }; struct big { long a[3]; };\n";
    const LIST: &str = "char p0, short p1, int p2, float p3, struct ints p4, struct mixed p5, double p6, struct big p7, unsigned char p8, struct fl p9, struct tiny p10, long p11, _Bool p12, struct ints p13, float p14, double p15, double p16, double p17, double p18";
    let functions = [
        ("many", format!("{TYPES} char out[19 * 24]; void *memcpy(void *, const void *, unsigned long);\nstruct big many({LIST}) {{ memcpy(out, &p0, 1); return p7; }}")),
        ("va", format!("{TYPES} void take(va_list ap);\nvoid va(int p0, double p1, struct big p2, ...) {{ va_list ap; va_start(ap, p2); take(ap); }}")),
    ];
    let mut dirs = vec![];
    for (name, source) in &functions {
        let shown = vcc_on(source, &format!("abi-{name}-prompt"), &["--prompts"], &[]).dir;
        let out = Command::new(env!("CARGO_BIN_EXE_vcc")).args(["--prompts", "main.c"]).current_dir(&shown).output().unwrap();
        let prompt = String::from_utf8(out.stdout).unwrap();
        // "  -8(%rbp): void *p", "  -24(%rbp): char v[24]" or "  -8(%rbp): something, 8 bytes"
        let slots: Vec<(String, String, u32)> = prompt
            .lines()
            .filter_map(|l| {
                let (at, rest) = l.strip_prefix("  ")?.split_once(": ")?;
                if !at.ends_with("(%rbp)") {
                    return None;
                }
                if let Some((n, size)) = rest.strip_suffix(" bytes").and_then(|r| r.split_once(", ")) {
                    return Some((n.to_string(), at.to_string(), size.parse().unwrap()));
                }
                let (t, n) = rest.rsplit_once(' ')?;
                let size = match (t.rsplit(' ').next().unwrap(), n.split_once('[')) {
                    (_, Some((_, n))) => n.trim_end_matches(']').parse().unwrap(),
                    ("char" | "_Bool", _) => 1,
                    ("short", _) => 2,
                    ("int" | "float", _) => 4,
                    _ => 8,
                };
                Some((n.split('[').next().unwrap().trim_start_matches('*').to_string(), at.to_string(), size))
            })
            .collect();
        let slot = |n: &str| slots.iter().find(|s| s.0 == n).unwrap_or_else(|| panic!("no {n} in\n{prompt}")).1.clone();
        let mut body = String::from(".Lbody:\n");
        if *name == "many" {
            for i in 0..19 {
                let (_, at, size) = slots.iter().find(|s| s.0 == format!("p{i}")).unwrap();
                body += &format!(" leaq {at}, %rsi\n leaq out+{}(%rip), %rdi\n movl ${size}, %edx\n call memcpy\n", i * 24);
            }
            body += &format!(" movq {}, %rdi\n leaq {}, %rsi\n movl $24, %edx\n call memcpy\n xorl %eax, %eax\n jmp .Lreturn\n", slot("__result"), slot("p7"));
        } else {
            let value = |key: &str| prompt.split(&format!("{key} = ")).nth(1).unwrap().split([',', '\n']).next().unwrap().replace("the address ", "");
            let ap = |off: i64| format!("{}(%rbp)", slot("ap").split('(').next().unwrap().parse::<i64>().unwrap() + off);
            body = format!(
                ".Lbody: movl ${}, {}\n movl ${}, {}\n leaq {}, %rax\n movq %rax, {}\n leaq {}, %rax\n movq %rax, {}\n leaq {}, %rdi\n call take\n",
                value("gp_offset"), ap(0), value("fp_offset"), ap(4), value("overflow_arg_area"), ap(8), slot("register save area"), ap(16), ap(0)
            );
        }
        let r = vcc_on(source, &format!("abi-{name}"), &["-c", "-o", "f.o"], &[&body]);
        assert!(r.ok, "{}\n{prompt}", r.stderr);
        dirs.push(r.dir.join("f.o"));
    }
    let caller = format!(
        r#"{TYPES}
#include <stdio.h>
#include <string.h>
extern char out[]; struct big many({LIST}); void va(int, double, struct big, ...);
void take(va_list ap) {{
    for (int i = 0; i < 8; i++) {{ if (va_arg(ap, int) != 100 + i) printf("int %d wrong\n", i); if (va_arg(ap, double) != i + .5) printf("double %d wrong\n", i); }}
    struct big b = va_arg(ap, struct big); if (b.a[2] != 33) puts("struct wrong");
    puts("took");
}}
int main(void) {{
    char p0 = -5; short p1 = -300; int p2 = 70000; float p3 = 1.5f; struct ints p4 = {{ 4, 5 }}; struct mixed p5 = {{ 5.5, 6 }}; double p6 = 6.5; struct big p7 = {{ {{ 71, 72, 73 }} }};
    unsigned char p8 = 200; struct fl p9 = {{ 9, 10, 11 }}; struct tiny p10 = {{ "ab" }}; long p11 = 1L << 40; _Bool p12 = 1; struct ints p13 = {{ 13, 14 }}; float p14 = 14.5f; double p15 = 15.5, p16 = 16.5, p17 = 17.5, p18 = 18.5;
    struct big r = many(p0, p1, p2, p3, p4, p5, p6, p7, p8, p9, p10, p11, p12, p13, p14, p15, p16, p17, p18);
    if (memcmp(&r, &p7, 24)) puts("result wrong");
#define CHECK(n, size) if (memcmp(out + n * 24, &p##n, size)) puts("p" #n " wrong");
    CHECK(0, 1) CHECK(1, 2) CHECK(2, 4) CHECK(3, 4) CHECK(4, 9) CHECK(5, 12) CHECK(6, 8) CHECK(7, 24) CHECK(8, 1) CHECK(9, 12) CHECK(10, 3) CHECK(11, 8) CHECK(12, 1) CHECK(13, 9) CHECK(14, 4) CHECK(15, 8) CHECK(16, 8) CHECK(17, 8) CHECK(18, 8)
    va(1, 2.5, p7, 100, .5, 101, 1.5, 102, 2.5, 103, 3.5, 104, 4.5, 105, 5.5, 106, 6.5, 107, 7.5, (struct big){{ {{ 31, 32, 33 }} }});
    return 0;
}}"#
    );
    let dir = dirs[0].parent().unwrap();
    std::fs::write(dir.join("caller.c"), caller).unwrap();
    let o = Command::new("gcc").args(["-w", "caller.c", "-o", "caller"]).args(&dirs).current_dir(dir).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let o = Command::new(dir.join("caller")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout), "took\n");
}

#[test]
fn writes_bytes() {
    // jmp over int3; counter = 5; call puts; return 0; and a string of its own.
    let code = "Here it is:\n.Lbody:\neb rel8(.Lon) # jmp .Lon\ncc # int3\n.Lon:\nc7 05 rel32(counter-4) 05000000 # movl $5,counter(%rip)\n48 8d 3d rel32(.Lhi) # leaq .Lhi(%rip),%rdi\ne8 rel32(puts) # call puts\n31 c0 # xorl %eax,%eax\ne9 rel32(.Lreturn) # jmp .Lreturn\n.Lhi: 68 69 00\n";
    let r = vcc("raw", &["--raw"], &["```\n.Lbody:\nmov eax\n```", "31 c0", ".Lbody: 5b # popq %rbx\n", code]);
    assert!(r.ok, "{}", r.stderr);
    assert!(r.asked[0].contains("rel32(name)") && !r.asked[0].contains("The assembler is small"));
    assert!(r.asked[1].contains("`mov' is not a hex byte"));
    assert!(r.asked[2].contains("must start with the label .Lbody:"));
    assert!(r.asked[3].contains("entry, exit and stack frame are already written"));
    let o = Command::new(r.dir.join("prog")).output().unwrap();
    assert_eq!((o.status.code(), &*o.stdout), (Some(0), &b"hi\n"[..]));
}

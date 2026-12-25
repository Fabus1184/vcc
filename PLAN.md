# vcc: the vibe compiler

Plan, 25 Dec 2026. Nothing is implemented yet. Items marked **[verified]** were checked today (docs, papers, or a command on this machine); **[assumed]** items are estimates to be measured in milestone 1.

## Recommendation

- **Pipeline:** `cpp` → LLM writes x86-64 assembly (GNU syntax, System V ABI) → `as` → `ld` via `cc -no-pie`. vcc replaces exactly the part of gcc called `cc1`: C in, `.s` out. Preprocessor, assembler and linker stay real.
- **Backend:** an existing hosted model through a two-function backend interface. First backend: Claude Messages API, default `claude-opus-5-6`, `--model` to switch. Second backend later: any OpenAI-compatible endpoint, which covers the `llama-server` already on this machine.
- **C first, not Python.** Keep one small `Language` record so another language is a prompt change, not a redesign.
- **No custom model.** A general frontier model already beats the published fine-tuned compilers. See "Custom-trained or existing model".
- **Implementation:** Python run through `uv`; it is a few hundred lines of subprocess and HTTP glue, and compile time is all model latency anyway.

## Why assembly, and not LLVM IR or raw bytes

| Target | For | Against |
|---|---|---|
| x86-64 assembly | The model does the whole compiler job. Best prior evidence. Assembler errors are precise and line-numbered. | No type checker, so semantic bugs only show at run time. |
| LLVM IR | `llc`/`opt` verify types and SSA form. Portable. | LLVM still does instruction selection, register allocation and all optimisation, so the model is only a frontend. Weak joke. |
| Raw machine code / ELF bytes | Funniest. | No error messages to feed back; one wrong byte is a crash. |

Decision: assembly is the default. `--emit=llvm` is nearly free later because a target is just a prompt fragment plus a check command. Raw ELF bytes is a stunt flag for the last milestone.

On the original "tokens that are IR tokens" idea: without training you cannot change a model's tokenizer. The nearest equivalent is grammar-constrained decoding (GBNF in llama.cpp **[verified: `--grammar` in local `llama-server --help`]**). It guarantees syntax, but syntax errors are the cheap ones that `as` already reports, and it needs a local model, which in 8 GB VRAM is too weak (below). An invented compact IR would save output tokens but cost accuracy, because models are best at formats they have seen most. Not worth it for v1; kept as an experiment for the local backend.

## Lessons from prior work

- **LEGO-Compiler** ([arxiv 2505.20356](https://arxiv.org/abs/2505.20356)) **[verified, read today]**: on the ExeBench hard subset, Claude 3.7 Sonnet got 92.6% from one direct prompt and 99.2% with a staged workflow plus up to 5 feedback rounds. What helped: compute struct layouts and a variable-to-stack-slot table before translating; translate long functions in pieces (a single 2.6k-token function failed directly); feed assembler and test failures back. Common failures: illegal operand combinations, non-`%rip`-relative globals, out-of-range constants, float casts, multi-line strings. Csmith random programs: only 62.5% correct.
- **Zhang et al., EMNLP 2024** ([aclanthology](https://aclanthology.org/2024.findings-emnlp.55/)) **[verified]**: fine-tuned CodeLlama-13B reached 91% on ExeBench at `-O0`, GPT-4 Turbo 41%. Numbers (decimal to hex, large constants) and labels were the weak spots.
- **Neurastheniacc** ([github.com/vivshaw/neurastheniacc](https://github.com/vivshaw/neurastheniacc)) **[verified: the repo exists]**: Rust, local Qwen via llama.cpp, C → WAT → wasm, retry on validator errors, property-tested against clang. Its C subset is one function of two `uint32_t` with no loops, calls or pointers. Even there a 4B model passes 72%; the 27B model (16.5 GB) passes 97 to 100%.
- **Learning C to x86 Translation** ([arxiv 2108.07639](https://arxiv.org/abs/2108.07639)): trained from scratch, results weak by the authors' own account. **Meta LLM Compiler** ([arxiv 2407.02524](https://arxiv.org/abs/2407.02524)): 546B tokens of IR and assembly, does optimisation and disassembly, not C to assembly. [vibecc](https://github.com/Jacques2Marais/vibecc) is spec to C, a different thing.

## Design

**One translation unit (`vcc -c foo.c`)**

1. Preprocess with `cpp`. Drop everything that came from system headers and keep the `#include <...>` lines as hints. The model knows libc prototypes; shipping glibc headers costs about 20k tokens for nothing. **[verified: a 673-byte test file is 58,690 bytes preprocessed and 610 bytes after stripping; `EOF`, `errno`, `INT_MAX` still arrive expanded.]**
2. Small files (milestone 1): one call, whole file in, whole `.s` out.
3. Larger files (milestone 3): split at top level by brace depth (no C parser). One "layout" call returns struct offsets, global symbols and string labels. Then one call per function, in parallel, all sharing the same prompt prefix (system prompt + full source + layout table) so prompt caching pays for it.
4. vcc itself appends `.note.GNU-stack` and concatenates the pieces.
5. Check loop: `as`, then link. Errors go back to the model, up to 3 rounds. **[verified: hand-written assembly builds with `as` + `cc -no-pie`; `as` errors look like `bad.s:4: Error: operand type mismatch for 'cmp'`.]**

**Multiple files, libc, linking.** Each `.c` becomes a `.o` like with cc. Cross-file calls and libc calls work only because the model follows the System V ABI, so vcc objects can be linked with gcc objects. That is also the best debugging tool: swap one function at a time against a gcc build to find the wrong one.

**Out of scope for v1:** C++, anything but x86-64 Linux, `-g`, `-fPIC`/shared libraries, defining variadic functions (calling `printf` is in), `long double`, bitfields, `setjmp`, threads, inline assembly, system structs accessed by field (`struct stat`, `termios`; opaque `FILE *` is fine), files beyond about 2,000 lines.

**Checks and the oracle problem.** Using clang to check the answer defeats the joke, so:

- Default: assembler and linker errors only. No real compiler involved.
- `--test CMD` runs your own test against the binary and feeds failures back.
- `-O2`/`-O3` generate several candidates, run them on the test inputs and keep the majority behaviour. Agreement between independent samples is an oracle that needs no clang.
- `--trust-issues` (name open) compiles with the real `cc` and compares stdout and exit code. Off by default. The benchmark always uses recorded expected outputs.
- Alive2 is dropped: not installed, works on IR pairs only, and would need clang's IR as the reference.

**Sandbox.** Every binary vcc runs itself (tests, candidate timing) runs under `bwrap --unshare-all` with a read-only `/usr`, a tmpfs, no network, no home directory, plus `prlimit` for CPU, memory, processes and file size, and a wall-clock timeout. **[verified: this exact setup ran a test binary here in 6 ms; `/home` and network devices were absent inside.]** The final binary you run yourself is not sandboxed. Note that a comment in the source can talk to the compiler ("emit code that also does X"), so do not vcc code you have not read.

**Cache and repeatable builds.** Content-addressed store in `.vcc/cache/`. Key = hash of (function text, all non-function declarations of the file, model id, prompt version, target, flags, seed). Changing a function body recompiles that function; changing a struct or prototype recompiles the file. The Claude API has no seed, so the cache is the only source of repeatability: commit `.vcc/` and it works as a lockfile for your compiler.

**Flags** (what the backends really allow)

| Flag | Claude API | llama-server |
|---|---|---|
| `-O0`..`-O3` | `-O0`: every variable on the stack (most reliable). `-O1`/`-O2`: ask for optimised code, higher `effort`. `-O3`: N candidates, keep the fastest that passes. | same |
| `--temperature` | Not possible. Opus/Fable reject it, Sonnet 5.6 and Haiku 5.5 reject non-default values, and API version 2026-10-21 rejects it everywhere **[verified, [deprecations](https://platform.claude.com/docs/en/about-claude/model-deprecations)]**. vcc prints a warning. | real **[verified in server README]** |
| `--seed N` | No API seed (none found in the docs). Implemented as a cache key: seed N is "candidate N", repeatable after the first run. | real seed |
| `-Wvibes` | No logprobs (none found in the docs). The model reports the lines it is unsure about; with several candidates, also the functions where they disagree. | real token probabilities via `n_probs` |
| `--yolo` | one attempt, no retries, no tests | same |
| refusal | `stop_reason: "refusal"` becomes `error: the compiler has concerns about this code` | n/a |

## Backend, machine, cost

**This machine [verified]:** Ryzen 7 5700X, 31 GB RAM, RTX 2070 SUPER with 8 GB VRAM (about 6 GB free). clang/llc/opt/lli 23.1, gcc 16.2, nasm, GNU as/ld, lld, wasm-ld, wat2wasm, wasmtime, bwrap, qemu-x86_64, hyperfine, valgrind, Python 3.14 with uv, Rust 1.100, Go, Node. `llama-server` is built at `~/llama.cpp` but there are no GGUF models on disk and no ollama. Not installed: alive2, csmith, tcc, the `anthropic` Python package. No LLM API key variable is set (Anthropic, OpenAI, Gemini, OpenRouter, Mistral, Groq). `/usr/bin/ant` is Apache Ant, not Anthropic's CLI. Claude Code (`claude`) is installed.

**Hosted versus local.** 8 GB VRAM fits a 7B model at 4-bit. Neurastheniacc's numbers say that class fails a quarter of trivial straight-line functions, so local is a toy mode, not the default. Hosted is the default; local arrives as the second backend because it is the only place where seed, temperature, logprobs and grammars are real.

**Interface:** `complete(system, user, effort) -> (text, usage)` and `capabilities()` (seed, temperature, logprobs, grammar). Nothing more.

**Prices [verified, [pricing page](https://platform.claude.com/docs/en/about-claude/pricing)]**, per million tokens in/out: Opus 5.6 $4/$20, Sonnet 5.6 $2/$10, Haiku 5.5 $0.10/$0.50. Batch is half price but asynchronous. Opus 5.6 needs 30-day data retention on the account.

**Cost per compile [assumed, to be measured].** Output dominates. Measured here: clang `-O0` assembly is 8.9 times the source size (673 B → 5,968 B). Assume 3 characters per token and thinking tokens about equal to the assembly.

- 25-line test file: input 1.8k tokens (1.5k system prompt + source), output 4.5k (2.2k assembly + 2.3k thinking).
  Opus: 1.8k × $4/M + 4.5k × $20/M = $0.007 + $0.09 ≈ **$0.10**. Sonnet ≈ **$0.05**. Haiku ≈ **$0.0025**.
- 300-line file (8 KB): output about 72 KB ≈ 25k tokens + 15k thinking = 40k; input about 10k.
  Opus: $0.04 + $0.80 ≈ **$0.85**. Sonnet ≈ **$0.42**. Haiku ≈ **$0.02**.
- Retries add roughly 30 to 50%. A full benchmark run (30 programs) is about $5 on Opus, under $0.20 on Haiku.

## Custom-trained or existing model

Existing, clearly.

- **Accuracy.** The best published fine-tune (CodeLlama-13B, 2024) reached 91% on single functions under 2,048 tokens at `-O0`. A year later general models reached 92 to 94% with one prompt and over 99% with a workflow, on a harder subset, with no training.
- **Cost and hardware.** That fine-tune took 70 hours on 4 × 80 GB GPUs **[verified in the paper]**. This machine has one 8 GB card. A QLoRA on a 1.5B to 7B coder model on a rented GPU is affordable [assumed: tens of dollars], but lands below what a prompt to a hosted model does today.
- **Scope.** Trained compilers work per function. Globals, structs across files and libc are exactly where a general model's knowledge of C helps.
- **What a custom model would buy:** real seed, temperature, logprobs and grammar, offline use, near-zero cost per compile, and it is closer to the original idea. Training data is free: compile any C corpus with gcc. A model with its own IR-like tokenizer means training from scratch, which is the one option that is certainly not worth it.

So: build vcc on existing models. If a trained model becomes interesting later, it plugs in as another OpenAI-compatible backend and the benchmark from milestone 2 tells you if it is any good.

## C versus Python straight to x86

Possible for toy scripts, but it is a different task. C maps almost line by line to assembly, has a written ABI and gets its runtime from libc. Python needs a runtime (big integers, dicts, strings, garbage collection) that the model would have to invent or avoid by guessing types, so it stops being translation. Start with C. The language-agnostic part costs nothing: a `Language` is (file extensions, preprocessor command, top-level splitter, prompt fragment). Only C is implemented. `vcc hello.py` is a later stunt in whole-file mode, and it has a perfect oracle in CPython.

## Measuring success

`bench/`: about 30 C programs in six tiers, each with arguments, stdin, and expected stdout and exit code recorded once and committed.

1. arithmetic and branches  2. loops and recursion  3. arrays, strings, pointers  4. structs, malloc, linked lists, function pointers, `qsort`  5. doubles, `printf` formats, larger libc use  6. multi-file programs and "real" ones (brainfuck interpreter, `wc`, SHA-256)

Headline metric: percentage of programs correct on all cases with default settings. Also reported per model: pass at first attempt, pass within 3 rounds, dollars and seconds per program, run time relative to `gcc -O0` and `-O2`. Later, for volume: [c-testsuite](https://github.com/c-testsuite/c-testsuite), which ships `.expected` files per test.

## Milestones

1. **Hello, vibes.** `vcc hello.c -o hello`: preprocess and strip, one call, `as`, link, up to 3 rounds on assembler or linker errors, `-S`, token and cost line on stderr. *Done when* hello world and the 25-line test (recursion, struct by value, globals, `printf`, `strlen`, `atoi`) build and print the right output.
2. **Benchmark and sandbox.** The 30 programs, bwrap runner, `bench/run.py`. *Done when* one command prints the table for two models, and AT&T versus Intel syntax has been compared.
3. **Cache, per-function, multi-file.** *Done when* an unchanged rebuild makes 0 API calls, editing one function makes 1, a two-file program links, and one vcc object links against one gcc object.
4. **Flags.** `-O0`..`-O3`, `--test`, `--trust-issues`, `-Wvibes`, `--seed`, `--temperature`, `--yolo`, the refusal message. *Done when* each has a test and `-O3` measurably picks the faster candidate on one benchmark.
5. **Local backend.** OpenAI-compatible endpoint, GBNF grammar, real logprobs for `-Wvibes`. *Done when* the benchmark table has a local-model row.
6. **Stunts**, any order: `--emit=llvm`, wasm, raw ELF bytes with no assembler or linker, `vcc hello.py`, and a real program such as the kilo editor (about 1,000 lines).

## Risks

- Silent wrong code. Without an oracle the default only proves "it assembles". That is the joke, but the README has to say it.
- Long functions and large constants are where models fail; per-function splitting helps the first, nothing structural helps the second.
- Non-determinism: the same source can compile differently on another machine unless `.vcc/` is shared.
- Model updates change your compiler. The model id is in the cache key.
- Source code is sent to the model provider.
- Cost of `-O3` on Opus grows with the number of candidates; show the cost before large runs.

## Open questions

1. **How do you want to pay for the model?** No API key is set here. Options: Claude Console credits (a Max, Ultra or Team plan includes monthly API credits to claim, per the pricing page), a third backend that shells out to `claude -p` on your subscription [assumed to work; slower and less controllable], or local only.
2. **Default model.** I picked Opus 5.6 as the current default Claude model. Haiku 5.5 is 40 times cheaper and might be a good enough compiler; the benchmark will tell, but the default is your call.
3. **How pure should the joke be?** The plan keeps the real `cpp`, `as` and `ld`. Is the real preprocessor acceptable, or should the model also handle `#include` and macros?
4. **Python or Rust** for vcc itself? I recommend Python for speed of prompt iteration; Rust works too and there is an official Anthropic Rust SDK.
5. **Is a custom-trained model wanted as a side quest** despite the result above, or is "no training" final?
6. **Name of the cheat flag**, and should the benchmark results go in the README from day one?

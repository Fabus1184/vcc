<div align="center">

# vcc ✨

**The vibe C compiler.** A real toolchain with a language model as its code generator.

[![CI](https://github.com/Fabus1184/vcc/actions/workflows/ci.yml/badge.svg)](https://github.com/Fabus1184/vcc/actions/workflows/ci.yml)
![Target](https://img.shields.io/badge/target-x86--64_Linux-2f6feb)
![Correctness](https://img.shields.io/badge/correct-usually-d29922)
[![License: MIT](https://img.shields.io/badge/license-MIT-3fb950)](LICENSE)

<img src="docs/demo.svg" alt="Left: the C source of mandelbrot.c. Right: vcc compiles it and the program draws the Mandelbrot set." width="880">

</div>

Preprocessor, type checker, assembler and linker are ordinary Rust, written for this project.
Only the function bodies are turned into instructions by a cheap model. It is a joke that
works; do not ship anything built with it.

## Quick start

Needs x86-64 Linux with glibc, stable Rust and an [OpenRouter](https://openrouter.ai) key.
Your source code is sent to OpenRouter and the model's provider.

```sh
cargo build --release
echo 'openrouter_api_key = "sk-or-..."' > config.toml    # or set $OPENROUTER_API_KEY
target/release/vcc tests/hello.c -o hello && ./hello
```

## How it works

<img src="docs/how.svg" alt="foo.c goes through the preprocessor, type checker, language model, assembler and linker to a.out. Assembler errors go back to the language model." width="880">

vcc computes everything that has one right answer: types, layouts, constants, global data,
stack slots, function entry and exit. The model gets one function at a time, as C plus those
facts, and writes the instructions in between. Broken answers go back up to three times.

`vcc --prompts foo.c` shows exactly what it would be asked, for free.

## Is the program right?

Usually. Correct builds of the [test programs](tests), with the default DeepSeek V4.1 Flash:

| | `--effort low` (default) | `--effort none` |
|---|---|---|
| 5 small programs | 29 of 30 | 11 of 15 |
| `calc`: 13 functions, parser, hash table | 14 of 14 | 0 of 3 |
| `bits`: SHA-256, float matrices | 12 of 14 | 0 of 3 |

The prompt was tuned on all but `bits`, so expect less from your own code. By default vcc only
checks that a program assembles and links. To check that it works, add a test:

```sh
vcc add.c -o add --test '[ "$($PROG 2 3)" = 5 ]'
```

Failures go back to the model, and no program is written unless the test passes. The test runs
in a sandbox (needs `bwrap`); the finished program does not.

## Options

The usual `-o -E -S -c -D -U -I -l`, plus:

| | |
|---|---|
| `--test CMD` | test the finished program |
| `--cache` | reuse functions from earlier `--cache` builds |
| `--prompts`, `--chat`, `-v` | show the questions, the whole conversation, the errors sent back |
| `--model ID`, `--effort E` | another OpenRouter model, how hard it thinks |
| `--json` | report on stdout as JSON: outputs, errors with file and line, cost per function |

## Limits

- **C:** no variable-length arrays, `long double`, `_Atomic`, `_Complex`, thread-local
  variables, inline assembly or old-style function definitions
- **Assembler:** integer and SSE2 instructions only
- **Linker:** dynamic glibc executables only, no `.a` archives, no debug info
- **Optimiser:** `-O2` and friends are passed on to the model, which does what it can

## Tests

```sh
cargo test        # offline and free; needs gcc, binutils and bwrap
tests/run.sh      # through the model, for a few cents at most
```

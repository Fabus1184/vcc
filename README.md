<div align="center">

# vcc ✨

**The vibe C compiler.** A real toolchain with a language model as its code generator.

[![CI](https://github.com/Fabus1184/vcc/actions/workflows/ci.yml/badge.svg)](https://github.com/Fabus1184/vcc/actions/workflows/ci.yml)
![Target](https://img.shields.io/badge/target-x86--64_Linux-2f6feb)
![Correctness](https://img.shields.io/badge/correct-usually-d29922)
[![License: MIT](https://img.shields.io/badge/license-MIT-3fb950)](LICENSE)

<img src="docs/demo.svg" alt="Left: the C source of mandelbrot.c. Right: vcc compiles it and the program draws the Mandelbrot set." width="880">

</div>

## Features

- ⚡ **Massively parallel.** All functions compile at the same time. The only limits are your internet and your API.
- 🪶 **Needs no compute.** On your device, anyway.
- ☁️ **Cloud-native** code generation.
- 🧠 **Understands your variable names.** gcc could never.
- 🎨 **Artisanal binaries.** No two builds are quite the same.
- 🩹 **Self-healing.** Assembler errors and failed `--test` runs go back to the model.
- 📈 **Gets better without updates.** Just pass a smarter `--model`.
- 🚀 **Supports `-O3`.** By asking nicely.
- 💸 **Transparent pricing.** `hello.c` compiles for $0.00004.
- 📦 **No gcc, no LLVM, no binutils.** Own preprocessor, type checker, assembler and linker.
- 🤖 **`--json`** for your other robots.
- 🦀 **Written in Rust.**

## Try it

```sh
echo 'openrouter_api_key = "sk-or-..."' > config.toml
vcc tests/hello.c -o hello && ./hello
```

Needs x86-64 Linux and an [OpenRouter](https://openrouter.ai) key. [Build it](CONTRIBUTING.md) first. Your code goes to OpenRouter and the model's provider.

## How it works

<img src="docs/how.svg" alt="foo.c goes through the preprocessor, type checker, language model, assembler and linker to a.out. Assembler errors go back to the language model." width="880">

Everything with one right answer is computed. The rest is vibes. `vcc --prompts foo.c` shows what the model gets to see.

## Does it work?

Surprisingly often. Correct builds out of 10, with DeepSeek V4.1 Flash:

| | Functions | `-O0` | `-O2` |
|---|---:|---:|---:|
| [`hello`](tests/hello.c) | 1 | 10 | 10 |
| [`mandelbrot`](tests/mandelbrot.c) | 2 | 10 | 9 |
| [`floats`](tests/floats.c): Newton's method, conversions | 2 | 10 | 10 |
| [`brainfuck`](tests/brainfuck.c): an interpreter | 2 | 10 | 10 |
| [`lists`](tests/lists.c): linked list, `qsort` | 3 | 10 | 10 |
| [`mix`](tests/mix.c): recursion, structs, strings | 3 | 10 | 10 |
| [`numbers`](tests/numbers.c): primes, 50!, linear equations | 6 | 7 | 10 |
| [`sort`](tests/sort.c): four sorting algorithms | 7 | 5 | 9 |
| [`bits`](tests/bits.c): SHA-256, float matrices | 7 | 7 | 9 |
| [`calc`](tests/calc.c): parser, hash table | 13 | 9 | 9 |
| [`chess`](tests/chess.c): move generator | 13 | 6 | 9 |
| [`lisp`](tests/lisp.c): interpreter with closures | 31 | 7 | 8 |

**It also compiled Lua 5.4.** All of it: 1,055 functions, for about $0.28. Closures, coroutines and
the garbage collector work. The fine print: some files needed several tries, the good functions were
picked by comparing with gcc, and there are bugs left. `5 << 3` can be `0`, and `-0.0` prints as `0.0`.

The prompt was improved on these programs, so your own code may do worse. Do not ship this.

## Usage

```
usage: vcc [options] file...
  files: .c is vibed, .s is assembled, .o is linked
  -o FILE       output file
  -E            preprocess only
  -S            stop after vibing, write assembly
  -c            stop after assembling, write objects
  -D N[=V] -U N -I DIR -l LIB
  --test CMD    run a shell command on the finished program ($PROG), sandboxed;
                if it fails, its output goes back to the model
  -v            show the errors that are sent back to the model
  --prompts     show what the model would be asked, without asking it
  --cache       reuse functions accepted in earlier --cache builds, and keep new ones
  --chat        show the exact conversation with the model
  --model ID    OpenRouter model (or $VCC_MODEL)
  --effort E    how hard the model thinks: none, low (default), medium, high
  --json        report on stdout as JSON, for other tools
  -O LEVEL      passed on to the model: -O0 (default), -O1, -O2, -O3, -Os, ...
  -g, -W*, -std=* are accepted and ignored
```

<details>
<summary><b>Limits</b></summary>

- **C:** no variable-length arrays, `long double`, `_Atomic`, `_Complex`, thread-local variables, inline assembly or old-style function definitions
- **Assembler:** integer and SSE2 instructions only
- **Linker:** dynamic glibc executables only, no `.a` archives, no debug info

</details>

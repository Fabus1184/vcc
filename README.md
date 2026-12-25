<div align="center">

# vcc ✨

**The vibe C compiler.** A real toolchain with a language model as its code generator.

[![CI](https://github.com/Fabus1184/vcc/actions/workflows/ci.yml/badge.svg)](https://github.com/Fabus1184/vcc/actions/workflows/ci.yml)
![Target](https://img.shields.io/badge/target-x86--64_Linux-2f6feb)
![Correctness](https://img.shields.io/badge/correct-usually-d29922)
[![License: MIT](https://img.shields.io/badge/license-MIT-3fb950)](LICENSE)

<img src="docs/demo.svg" alt="Left: the C source of mandelbrot.c. Right: vcc compiles it and the program draws the Mandelbrot set." width="880">

</div>

## Why

- 🔮 **No code generator.** Just a language model and good vibes.
- 🧱 **No gcc, no `as`, no `ld`.** Preprocessor, type checker, assembler, linker: all homemade, in Rust.
- ⚡ **Massively parallel.** 16 functions at a time. Your bottleneck is how long the model thinks.
- 💸 **Pay per compile.** `hello.c` costs $0.00004. You get a receipt.
- 🚀 **`-O2` is a polite request.**
- 🔁 **Fixes its own mistakes.** Assembler errors go straight back to the model.
- 🧪 **`--test`** sends failing runs back until the program works, or the model gives up.
- 🤖 **`--json`** for your other robots.

## Try it

```sh
cargo build --release
echo 'openrouter_api_key = "sk-or-..."' > config.toml
target/release/vcc tests/hello.c -o hello && ./hello
```

x86-64 Linux, stable Rust, an [OpenRouter](https://openrouter.ai) key. Your code goes to OpenRouter and the model's provider.

## How it works

<img src="docs/how.svg" alt="foo.c goes through the preprocessor, type checker, language model, assembler and linker to a.out. Assembler errors go back to the language model." width="880">

Everything with one right answer is computed. The rest is vibes. `vcc --prompts foo.c` shows what the model gets to see.

## Does it work?

Surprisingly often. Correct builds out of 10, with DeepSeek V4.1 Flash:

| | Functions | `-O0` | `-O2` |
|---|---:|---:|---:|
| [`hello`](tests/hello.c) | 1 | 10 | 10 |
| [`mandelbrot`](tests/mandelbrot.c) | 2 | 9 | 10 |
| [`floats`](tests/floats.c): Newton's method, conversions | 2 | 9 | 9 |
| [`brainfuck`](tests/brainfuck.c): an interpreter | 2 | 9 | 10 |
| [`lists`](tests/lists.c): linked list, `qsort` | 3 | 10 | 10 |
| [`mix`](tests/mix.c): recursion, structs, strings | 3 | 10 | 10 |
| [`numbers`](tests/numbers.c): primes, 50!, linear equations | 6 | 10 | 10 |
| [`sort`](tests/sort.c): four sorting algorithms | 7 | 6 | 8 |
| [`bits`](tests/bits.c): SHA-256, float matrices | 7 | 8 | 9 |
| [`calc`](tests/calc.c): parser, hash table | 13 | 10 | 9 |
| [`chess`](tests/chess.c): move generator | 13 | 7 | 10 |
| [`lisp`](tests/lisp.c): interpreter with closures | 31 | 7 | 5 |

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

<details>
<summary><b>Tests</b></summary>

```sh
cargo test        # offline and free; needs gcc, binutils and bwrap
tests/run.sh      # through the model, for a few cents
```

</details>

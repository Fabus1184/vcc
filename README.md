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
- 🐛 **Makes development more interesting.** Now the compiler can introduce bugs too.
- 🧐 **Proofreads its own machine code.** `--yolo` if you'd rather not know.
- 🩹 **Self-healing.** Assembler errors and failed `--test` runs go back to the model.
- 📈 **Gets better without updates.** Just pass a smarter `--model`.
- 🚀 **Supports `-O3`.** By asking nicely.
- 💸 **Transparent pricing.** `hello.c` compiles for $0.00006 with the default model.
- 📦 **No gcc, no LLVM, no binutils.** Own preprocessor, type checker, assembler and linker.
- 🤖 **`--json`** for your other robots.
- 🦀 **Written in Rust.**

## Try it

```sh
export OPENROUTER_API_KEY=sk-or-...     # or in .env
vcc tests/hello.c -o hello && ./hello
```

Needs x86-64 Linux and an [OpenRouter](https://openrouter.ai) key, or `ANTHROPIC_API_KEY` for `--model claude-haiku-5-5`. [Build it](CONTRIBUTING.md) first. Your code goes to whoever runs the model.

## How it works

<img src="docs/how.svg" alt="foo.c goes through the preprocessor, type checker, language model, assembler and linker to a.out. Assembler errors go back to the language model, and so does what the proofreader finds." width="880">

Everything with one right answer is computed. The rest is vibes. The model gets low-level C,
where structs and constants are resolved already: `node->next = head` becomes
`*(void **)(node + 8/*next*/) = head`. `vcc --low foo.c` shows it, and `--prompts` the whole question.

## Trust me bro benchmarks

<div align="center">
<img src="docs/doom.png" alt="A gunfight in Doom's first level, seen from behind the pistol" width="640"><br>
<sub>Yes, it runs Doom. All 975 functions written by a language model. Levels and art: <a href="https://freedoom.github.io">Freedoom</a>.</sub>
</div>

Surprisingly often. Every build is one `vcc` call with `claude-haiku-5-5`, no cherry-picking:

| | Functions | Right | Cost | Time | |
|---|---:|---:|---:|---:|---|
| [`hello`](tests/hello.c) | 1 | 10/10 | $0.00039 | 3 s | |
| [`bits`](tests/bits.c): SHA-256, float matrices | 7 | 9/10 | $0.017 | 41 s | |
| [`chess`](tests/chess.c): move generator | 13 | 10/10 | $0.030 | 50 s | |
| [`lisp`](tests/lisp.c): interpreter with closures | 31 | 10/10 | $0.036 | 44 s | |
| [cJSON](https://github.com/DaveGamble/cJSON), unmodified, proofread by `claude-sonnet-5-6` | 114 | 5/5 | $0.92 | 153 s | |
| [zlib](https://zlib.net), unmodified, proofread by `claude-sonnet-5-6` | 155 | 1/1 | $2.71 | 10 min | |
| [chibicc](https://github.com/rui314/chibicc), a C compiler, unmodified, proofread by `claude-sonnet-5-6` | 297 | 1/1 | $2.89 | 5 min | 🎉 after an earlier version of vcc failed |
| [Doom](https://github.com/ozkl/doomgeneric), unmodified, proofread by `claude-sonnet-5-6` | 975 | 1/3 | $7.44 | 13 min | 🎉 after two builds with 974 and 973 functions right |
| [Lua 5.4](https://www.lua.org), unmodified, proofread by `claude-sonnet-5-6` | 1,055 | 1/1 | $9.43 | 16 min | 🎉 after earlier versions of vcc failed |

Eight more small programs in [`tests`](tests) were right 80 of 80 times.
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
  --low         show the low-level C it gets to read
  --yolo        no proofreading: cheaper, faster, wronger
  --cache       reuse functions accepted in earlier --cache builds, and keep new ones
  --chat        show the exact conversation with the model
  --model ID    OpenRouter model, or claude-... from Anthropic (or $VCC_MODEL)
  --proofreader ID
                another model for proofreading, with at least medium
                effort (or $VCC_PROOFREADER)
  --fallback ID another model for functions the model refuses to compile
                (or $VCC_FALLBACK)
  --effort E    how hard the model thinks: none, low (default), medium, high
  --json        report on stdout as JSON, for other tools
  -O LEVEL      passed on to the model: -O0 (default), -O1, -O2, -O3, -Os, ...
  $VCC_LOG      write a log to stderr: info, debug, trace, or filters
  -g, -W*, -std=* are accepted and ignored
```

<details>
<summary><b>Limits</b></summary>

- **C:** no variable-length arrays, `_Atomic`, `_Complex`, `__int128`, thread-local variables, inline assembly or `float` parameters in old-style function definitions
- **Assembler:** integer, SSE2 and x87 instructions only
- **Linker:** dynamic glibc executables only, no `.a` archives, no debug info

</details>

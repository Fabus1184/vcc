<div align="center">

# vcc ✨

**The vibe C compiler.** A real toolchain with a language model where the code generator should be.

[![CI](https://github.com/Fabus1184/vcc/actions/workflows/ci.yml/badge.svg)](https://github.com/Fabus1184/vcc/actions/workflows/ci.yml)
![Rust](https://img.shields.io/badge/Rust-2021-b7410e?logo=rust&logoColor=white)
![Target](https://img.shields.io/badge/target-x86--64_Linux-2f6feb)
![Code generator](https://img.shields.io/badge/code_generator-DeepSeek_V4.1_Flash-6e40c9)
![Correctness](https://img.shields.io/badge/correct-usually-d29922)
[![License: MIT](https://img.shields.io/badge/license-MIT-3fb950)](LICENSE)

<img src="docs/demo.svg" alt="Terminal session: vcc compiles hello.c, reports an error in bad.c and compiles brainfuck.c" width="780">

[Quick start](#quick-start) · [How it works](#how-it-works) · [Is the program right?](#is-the-program-right) · [Usage](#usage) · [Limits](#limits) · [Tests](#tests)

</div>

vcc compiles C to native Linux executables. The preprocessor, type checker, assembler and
linker are ordinary, deterministic Rust, written for this project. The step in the middle,
turning a function into instructions, is an API call to a cheap language model.

This is a joke that works. Please do not ship anything built with it.

## Quick start

You need x86-64 Linux with glibc and its headers, a recent stable Rust, and an
[OpenRouter](https://openrouter.ai) key.

```sh
cargo build --release
ln -s target/release/vcc vcc
echo 'openrouter_api_key = "sk-or-..."' > config.toml    # or set $OPENROUTER_API_KEY

./vcc tests/hello.c -o hello && ./hello
```

> [!NOTE]
> Your source code is sent to OpenRouter and to the provider of the model.

## How it works

```mermaid
flowchart LR
    C([foo.c]) --> PP[Preprocessor] --> FE[Parser and<br>type checker]
    FE -->|one call per function| M{{Language model}}
    M --> CK[Check]
    CK -->|errors, up to 3 times| M
    CK --> AS[Assembler]
    FE -->|global data| AS
    AS --> LD[Linker] --> X([a.out])
    X -.->|"--test failed"| M
    style M fill:#6e40c9,color:#fff,stroke:#6e40c9
```

Everything with exactly one right answer is computed, not vibed:

| Done by vcc | Done by the model |
|---|---|
| Macros and `#include`, system headers too | Choosing the instructions of each function body |
| Types, and errors in the C source | |
| Struct layouts, `sizeof`, constants | |
| Global data and string literals | |
| Calling convention, and a stack slot for every variable | |
| Function entry and exit | |
| Machine code, ELF files, dynamic linking | |

Each function that is actually used goes to the model in a call of its own, all in
parallel. The model gets the C source plus the facts about whatever that function mentions.
Its answer is assembled separately. If it does not assemble, uses symbols the function does
not use, or touches the stack frame, the errors go back to the model.

<details>
<summary><b>What the model sees and answers for <code>hello.c</code></b></summary>

The question, after a [fixed system prompt](src/prompt.txt):

```text
Function `main'

int main(void) {
    printf("Hello, vibes!\n");
    return 0;
}

Calling convention of this function:
  returns in %eax

Stack frame, already set up, with the parameters stored in it:
  free 8-byte slots for intermediate values: -8(%rbp), -16(%rbp), -24(%rbp), -32(%rbp), -40(%rbp), -48(%rbp), -56(%rbp), -64(%rbp)

Already written around your code:
main:
    pushq %rbp
    movq %rsp, %rbp
    subq $64, %rsp
.Lbody:
    # your code, from the first statement on
.Lreturn:
    leave
    ret

Functions it uses:
  int printf(const char *__format, ...);

String literals, already in memory at these labels:
  .Lstr0: "Hello, vibes!\n"  (15 bytes)
```

The answer:

```asm
.Lbody:
    leaq .Lstr0(%rip), %rdi
    movl $0, %eax
    call printf
    movl $0, %eax
    jmp .Lreturn
```

`vcc --prompts foo.c` prints the questions for any file without asking them, for free.
`vcc --chat foo.c` shows the whole conversation, including the model's thinking.

</details>

## Is the program right?

Usually. The model gets the same question and does not always give the same answer. Correct
builds of the programs in [`tests/`](tests), measured on 25 December 2026:

| Program | What is in it | Default (`--effort low`) | `--effort none` |
|---|---|---|---|
| `hello` `mix` `lists` `floats` `brainfuck` | structs, recursion, lists, floating point, an interpreter | 29 of 30 | 11 of 15 |
| `calc` | 13 functions: parser, hash table, varargs, bit-fields, `qsort` | 14 of 14 | 0 of 3 |
| `bits` | SHA-256, float matrices, structs by value | 12 of 14 | 0 of 3 |

The prompt was tuned on all of these except `bits`, so expect your own code to do worse than
the table.

> [!WARNING]
> By default vcc only checks that a program assembles and links, not that it is right.

To catch wrong programs, give vcc a test:

```sh
./vcc add.c -o add --test '[ "$($PROG 2 3)" = 5 ]'
```

The command runs in `sh` with the new program as `$PROG`. If it fails, the command, its
output and its exit code go back to the model, for up to three rounds. No program is
written unless the test passes in the end, so let the test print what is wrong, for example
with `diff`.

Tests run in a sandbox and need [`bwrap`](https://github.com/containers/bubblewrap): no
network, no home directory, the current directory read-only, a private `/tmp`, 10 seconds.
The program you run yourself afterwards is not sandboxed.

## Usage

vcc takes the usual `cc` arguments: several files, `.c`, `.s` and `.o` mixed.

| Option | |
|---|---|
| `-o` `-E` `-S` `-c` `-D` `-U` `-I` `-l` | as in `cc` |
| `-O*` `-g` `-W*` `-std=*` | accepted and ignored |
| `--test CMD` | run a test on the finished program and send failures back |
| `--cache` | reuse functions accepted in earlier `--cache` builds, and keep new ones |
| `--prompts` | show what the model would be asked, without asking |
| `--chat` | show the whole conversation |
| `-v` | show the errors that are sent back |
| `--model ID` | another OpenRouter model, also `$VCC_MODEL` |
| `--effort E` | how hard the model thinks: `none`, `low` (default), `medium`, `high` |
| `--costs` | what all calls so far have cost |

Every build prints its price. `hello.c` takes about a second and $0.00002, the 13 functions
of `calc.c` about 20 to 30 seconds and $0.003.

## Limits

- **C:** no variable-length arrays, `long double`, `_Atomic`, `_Complex`, thread-local
  variables, inline assembly or old-style function definitions. They are reported as errors.
- **Assembler:** integer instructions and SSE2 in AT&T syntax. No x87, no AVX.
- **Linker:** dynamic executables against the system glibc. No `.a` archives, no debug info.
- **Optimiser:** no.

## Tests

```sh
cargo test        # everything but the model: free, offline, needs gcc, binutils and bwrap
tests/run.sh      # programs through the model: costs a few cents at most, needs bwrap
```

`cargo test` compares data layout, calling convention, encoded instructions and linked
programs with gcc and binutils, and runs the retry logic against a fake model.

<details>
<summary><b>Source map</b></summary>

| File | |
|---|---|
| [`src/pp.rs`](src/pp.rs) | preprocessor |
| [`src/cc.rs`](src/cc.rs) | parser, type checker, global data, one task per function |
| [`src/types.rs`](src/types.rs) | C types, layouts, calling convention |
| [`src/prompt.txt`](src/prompt.txt) | the system prompt |
| [`src/job.rs`](src/job.rs) | one function: ask, check, retry, cache |
| [`src/llm.rs`](src/llm.rs) | OpenRouter client and cost log |
| [`src/asm.rs`](src/asm.rs), [`src/insn.rs`](src/insn.rs) | assembler and instruction encoder |
| [`src/elf.rs`](src/elf.rs), [`src/link.rs`](src/link.rs) | object files and linker |
| [`src/sandbox.rs`](src/sandbox.rs) | the sandbox for `--test` |
| [`include/`](include) | the headers a compiler has to bring itself |

</details>

## See also

[Neurastheniacc](https://github.com/vivshaw/neurastheniacc) had a similar idea with a local
model and WebAssembly.

## License

[MIT](LICENSE)

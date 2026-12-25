# vcc, the vibe C compiler

A C compiler for x86-64 Linux with its own preprocessor, assembler and linker, and
a language model where the compiler should be.

    foo.c -> preprocessor -> LLM -> assembler -> linker -> a.out

    cargo build --release
    ./vcc tests/hello.c -o hello && ./hello

`vcc` works like `cc`: `-E -S -c -o -D -U -I -l`, several files, `.s` and `.o` inputs.
`--chat` shows the exact conversation with the model, `--costs` what every call so far
has cost. `vcc --help` lists the rest.

**It checks that the assembly assembles and links, not that it is right.** Errors from
the assembler and linker go back to the model, up to three times. A wrong program that
assembles is yours to find.

## Setup

`config.toml` in this directory (git-ignored), or `$OPENROUTER_API_KEY`:

    openrouter_api_key = "sk-or-..."

The default model is DeepSeek V4.1 Flash; `--model` or `$VCC_MODEL` picks another one.
Your source code is sent to OpenRouter and the model's provider. Every call is logged
in `costs.jsonl`.

## Limits

- Assembler: integer instructions and SSE2, AT&T syntax. No x87 (`long double`), no AVX.
- Linker: dynamic executables against the system glibc. No `.a` archives, no thread-local
  storage, no debug info.
- Headers come from the system, except the few a compiler has to bring (`include/`).

## Tests

    cargo test        # everything but the model: free, offline, needs gcc and binutils
    tests/run.sh      # programs through the model: costs a fraction of a cent, needs bwrap

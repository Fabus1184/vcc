# vcc, the vibe C compiler

A C compiler for x86-64 Linux with its own preprocessor, type checker, assembler and
linker, and a language model where the code generator should be.

    foo.c -> preprocessor -> parser and types -> LLM, once per function -> assembler -> linker -> a.out

    cargo build --release
    ./vcc tests/hello.c -o hello && ./hello

`vcc` works like `cc`: `-E -S -c -o -D -U -I -l`, several files, `.s` and `.o` inputs.
`vcc --help` lists the rest.

## What the model does, and what it does not

The front end does everything that has one right answer: types, errors in the C source,
struct layouts, constants, all global data, string literals, the calling convention, the
stack frame with a place for every variable, function entry and exit. Every function that
is actually used then goes to the model in a call of its own, in parallel: its C source plus
those facts about whatever it mentions. The model answers with the instructions in between.

    vcc --prompts foo.c    # exactly what the model would be asked, without asking
    vcc --chat foo.c       # the whole conversation, afterwards

Each answer is assembled on its own. If it does not assemble, uses symbols the function
does not use, or touches the frame, the model gets the errors, up to three times.

Every build asks the model anew. With `--cache`, accepted functions are kept in `cache/`
and reused by later `--cache` builds, so an unchanged function costs nothing.

## Is the program right?

Not necessarily: **by default vcc only checks that it assembles and links.** To catch
wrong programs as well, give it a test:

    ./vcc add.c -o add --test '[ "$($PROG 2 3)" = 5 ]'

The command runs in `sh` with the new program as `$PROG`. If it fails, the command, its
output and its exit code go to every function's conversation, for up to three rounds, and no
program is written unless the test passes in the end. So let the test print what is
wrong, for example with `diff`. It runs in a sandbox (needs `bwrap`): no network, no home
directory, the current directory read-only, a private `/tmp`, 10 seconds. The program you
run yourself afterwards is not sandboxed.

## Setup

`config.toml` in this directory (git-ignored), or `$OPENROUTER_API_KEY`:

    openrouter_api_key = "sk-or-..."

The default model is DeepSeek V4.1 Flash; `--model` or `$VCC_MODEL` picks another one.
Your source code is sent to OpenRouter and the model's provider. Every call is logged
in `costs.jsonl`; `vcc --costs` sums it up.

## Limits

- C: no variable-length arrays, `long double`, `_Atomic`, `_Complex`, thread-local variables,
  inline assembly or old-style function definitions. They are reported as errors.
- Assembler: integer instructions and SSE2, AT&T syntax. No x87, no AVX.
- Linker: dynamic executables against the system glibc. No `.a` archives, no debug info.
- Headers come from the system, except the few a compiler has to bring (`include/`).

## Tests

    cargo test        # everything but the model: free, offline, needs gcc and binutils
    tests/run.sh      # programs through the model: costs about a cent, needs bwrap

# Building

Needs stable Rust. The tests with a model take `OPENROUTER_API_KEY` or `ANTHROPIC_API_KEY` from
the environment or from `.env` in this directory.

```sh
cargo build --release     # target/release/vcc
```

# Testing

```sh
cargo test                # offline and free; needs gcc, binutils and bwrap
tests/table.py            # through the model: the benchmarks in the README; about $45 in total
tests/table.py lisp -n 2 --try    # one program, twice, numbers untouched
tests/table.py --costs    # what that has cost so far
```

# Watching

`VCC_LOG` writes a log to stderr, in the filter syntax of
[tracing](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html).
Every line says which function and which call it is about.

```sh
VCC_LOG=info vcc foo.c           # calls, tokens, cost, corrections
VCC_LOG=debug vcc foo.c          # also waiting, limits, progress of long answers, slowest functions
VCC_LOG=trace vcc foo.c          # also every question, thought and answer
VCC_LOG='debug,[function{name=main}]=trace' vcc foo.c    # all that only for main
```

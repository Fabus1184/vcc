# Building

Needs stable Rust. The tests with a model take `OPENROUTER_API_KEY` or `ANTHROPIC_API_KEY` from
the environment or from `.env` in this directory.

```sh
cargo build --release     # target/release/vcc
```

# Testing

```sh
cargo test                # offline and free; needs gcc, binutils and bwrap
tests/table.py            # through the model: the table in the README, for about a dollar
tests/table.py lisp -n 2 --try    # one program, twice, README untouched
tests/table.py --costs    # what that has cost so far
```

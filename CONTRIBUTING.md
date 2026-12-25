# Building

Needs stable Rust. `config.toml` with the OpenRouter key belongs in this directory;
`$OPENROUTER_API_KEY` works too.

```sh
cargo build --release     # target/release/vcc
```

# Testing

```sh
cargo test                # offline and free; needs gcc, binutils and bwrap
tests/run.sh              # through the model, for a few cents
N=10 tests/run.sh -O2     # every program ten times
```

@AGENTS.md

## CI commands

Run these before opening a pull request; CI runs the same ones:

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cd sidecar/photon && npm test
```

# DTP70 driver in Rust

A stand-alone driver and command-line tool for the X-Rite DTP70
chart-reading spectrophotometer. Read `docs/architecture.md` first: the
crates, the module layers, the design rules and the conventions.

- What the instrument needs (bytes, order, timeouts, guards, numerics) was
  worked out on one real unit and is recorded here: in the code, in `docs/`
  and in the golden fixtures of `crates/dtp70/tests/fixtures/`. Changing any
  of it is the owner's decision; structure and API are free
  (`docs/architecture.md` section 1 says which is which).
- The device is physical and irreplaceable-ish. `cargo test` is device-free
  (simulated instrument only). The built `dtp70` binary talks to the device:
  only `--help` and `--version` are safe to run unasked. Ask before anything
  is sent to the real unit.
- Latest stable Rust only (`rust-version` tracks it): use current language
  and standard-library features, not older idioms kept for old compilers.
- No C-isms: no status-code integers, sentinels, out-parameters or callback
  tables. Make illegal states unrepresentable; the set of commands that can
  be sent is defined by the types in `protocol::command`.
- After editing: `cargo fmt --all`, `cargo clippy --workspace --all-targets
  --all-features -- -D warnings`, `cargo test --workspace --all-features`,
  `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features`.
- No `unsafe`, and no `unwrap`/`expect`/`panic!`/unchecked indexing outside
  tests.
- Use `rg` and `fd`, not grep/find.

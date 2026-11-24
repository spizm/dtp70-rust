# DTP70 driver in Rust

A stand-alone driver and command-line tool for the X-Rite DTP70
chart-reading spectrophotometer. Read `docs/architecture.md` first: the
crates, the module layers, the design rules and the conventions.

- This is a redesign of the C driver in `../dtp70`, not a port. The C
  project's manual (`../dtp70/docs/`, start at `README.md`) and sources are
  the specification of what the instrument needs: bytes, order, timeouts,
  guards, numerics. Structure and API are decided here
  (`docs/architecture.md` section 1 says what is kept and what is free).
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

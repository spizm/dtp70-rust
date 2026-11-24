# Architecture

This is the design of the Rust DTP70 driver: the crates, the modules, the
types the modules share and the conventions the code follows. It is a
redesign, not a translation, of the C driver in `../dtp70` (a sibling
checkout). The C project remains the **specification of what the instrument
needs**: its manual (`../dtp70/docs/`) and its sources say which bytes go on
the wire, in which order, with which timeouts, which moves are safe, and how
raw counts become reflectance. All of that was worked out on one real unit
and is kept. How the code is organised is decided here, for Rust.

## 1. What is kept and what is free

Kept, because the instrument sees it or the measurement depends on it:

- every frame's bytes, the order of commands for a step, the timeouts, the
  waits, the retries (and the absence of retries);
- the set of commands that may be sent at all, with their exact parameter
  ranges, and the mechanical guards (`../dtp70/docs/driver-architecture.md`
  section 5);
- the dead-session rule (section 2 there) and the rule that a frame is built
  whole and sent with one write;
- the numerics: calibration, raw counts to reflectance, alignment fit, patch
  cutting, health checks, in `f64`, in the same order of operations where the
  result depends on it;
- user-visible behaviour of a read as `../dtp70/docs/standalone.md` describes
  it, unless this document says otherwise.

Free: everything else. Module boundaries, type design, error representation,
ownership, how state is tracked, the public API, the command-line interface.
Do not reproduce a C construct because the C has it: status-code integers,
out-parameters, sentinel values (-1 for unknown), flag fields that are valid
only when another flag is set, callback tables with a `void *` context,
hand-maintained tables that a type could replace, `_new`/`_delete` pairs,
and printf-style logging are all C answers to problems Rust answers
differently.

A change to anything in the first list is a decision for the owner, never a
side effect of restructuring. If the C sources and the manual disagree, the
C sources say what was run on the unit; note the disagreement in your report.

## 2. Crates

| Crate | Kind | Contents |
|---|---|---|
| `dtp70` (`crates/dtp70`) | library | The driver. No file formats, no terminal, no colour science beyond reflectance. Feature `usb` (default): the nusb transport. Feature `sim`: the simulated instrument |
| `dtp70-cli` (`crates/dtp70-cli`) | library + binary `dtp70` | The command: subcommands, `.ti2` charts, `.ti3`/JSON/CSV output, colorimetry, the operator's console. The binary is a thin `main`; everything testable is in the library |

The driver crate is usable on its own: a program that wants reflectances
from a sheet needs only `dtp70`.

## 3. The driver crate, by layer

A module uses only modules above it in this list.

| Module | Contents |
|---|---|
| `units` | Newtypes for the quantities the driver computes with: ticks per axis, millimetres, head speed, temperature, wavelength/band. Scale factors (mm per tick) and the conversions between them |
| `error` | The error types (section 5) |
| `transport` | `Transport` (write one frame, read one packet) and `Clock` (monotonic now, sleep): the driver's only way to the outside. `SystemClock` |
| `usb` (feature `usb`) | `UsbTransport`: `Transport` over nusb. Device discovery by VID:PID 0765:D070 |
| `protocol` | Pure, no I/O. `frame`: encoding a request, reassembling frames from 64-byte packets. `command`: every command the driver can send, as types (section 4). `status`: the instrument's status byte. `event`: unsolicited events |
| `link` | `Link<T, C>`: owns the transport and the clock. One command/reply exchange, one stream exchange, event recording, stale-frame drain, the dead-session rule. The only code that calls `Transport` |
| `mechanism` | What the driver knows about the mechanism (head position, sheet, lamp, tracked settings) and the guards that decide, from that record alone, whether a move or scan may be sent. Pure: `check(&Mechanism, &request) -> Result<(), Refusal>` and `apply(&mut Mechanism, &request, &outcome)` |
| `instrument` | `Instrument<T, C>`: `Link` + `Mechanism`. Every command goes through it: guard, send, reply, bookkeeping. One method per thing the instrument can do (`grip_sheet()`, `move_head_by()`, `scan_moving()`, ...) |
| `operator` | `Operator`: how the driver asks the application whether to start or abort. `options`: `Options`, `Tolerances`, `TriggerMode` |
| `session` | LED, button, trigger wait, page start (lamp temperature, grip) and finish (lamp off, eject), abort checks |
| `spectral` | Pure maths: stream records, raw counts to reflectance, calibration maths, health and UV/backer evaluation. `Spectrum` |
| `calibration` | Calibration constants read at start-up; stationary and moving scans with the lamp clock; full and mid-page calibration; lamp cool-down |
| `chart` | `ChartGrid` (what the caller describes) and `Chart` (validated geometry): the grid checks, bar layout |
| `align` | Alignment scans, the edge rule, the coordinate mapping from chart mm to ticks, per-row offsets |
| `scan` | The page read: row loop, rescans, patch cutting |
| `device` | `Dtp70<T, C>`: the public face. Open, identify, hold a sheet, read a chart, release, close |
| `sim` (feature `sim`) | `SimulatedInstrument`: implements `Transport` and `Clock` with virtual time. Answers as the unit does, renders a chart for the scans, records every frame it receives, can inject faults |

`lib.rs` re-exports the public API so that users write `dtp70::Dtp70`,
`dtp70::ChartGrid`, `dtp70::Error`. Modules that are implementation only are
`pub(crate)`.

## 4. Design rules

**The allow list is the type system.** The C driver keeps a table of
(mnemonic, payload length, range) and refuses at run time what is not in it.
Here a command that may not be sent cannot be written down: `protocol::command`
has one type (or enum variant) per permitted form, parameters are range-checked
newtypes (`Band`, `HeadSpeed`, `LedState`, `SampleCount`), and the write forms
of `SN`, `GG`, `UR`, `FS`, `LC`, `LW`, `SS` simply do not exist. Each command
knows its mnemonic, its payload encoding, whether it is a stream, its timeout
class and how its reply decodes into a typed value. A test lists every command
the crate can encode and compares mnemonic, payload length and ranges with
`../dtp70/docs/command-reference.md` section 11, so that adding a command is a
visible, reviewed act.

**Illegal states are unrepresentable.** `Option`, enums with data and
newtypes replace sentinels and paired flags: a head position is
`Known { x, y, uncertainty }` or `Unknown`; a Y ceiling is `Option<Ticks>`;
the lamp is an enum; constants that must be loaded before a page are a struct
that exists only once loaded, taken by reference by the code that needs them.
Where a sequence must happen in order and misuse is plausible, encode it
(a held sheet as a value, a guard object, a typestate); where it only adds
ceremony, do not.

**Values, not out-parameters or callbacks.** A read returns a
`SheetReading` (rows, columns, a `Spectrum` per patch, the read's
diagnostics). Functions return `Result<T, E>`. Iterators and slices replace
index arithmetic; `[row * cols + col]` appears in one accessor at most.

**Units are types.** A tick count on the X axis, a tick count on the Y axis
and a length in mm are different types, converted only through the scale
factors. Durations are `std::time::Duration`. Where a newtype would be
noise (a local `f64` in a formula), the name carries the unit: `_mm`,
`_ticks`, `_nm`, `_c` (Celsius), `_deg`, `_rad`, `_counts`.

**I/O at the edges, maths in the middle.** `protocol`, `mechanism`,
`spectral`, `chart` and the fitting and cutting parts of `align` and `scan`
are pure functions over data and are tested without any transport. Code that
talks to the instrument is generic over `T: Transport, C: Clock` (static
dispatch; no `dyn`, no global state, no interior mutability unless a concrete
need is documented).

**No panics in library code.** No `unwrap`, `expect`, `panic!`, slice
indexing that can fail, or arithmetic that can overflow on instrument data:
bytes from the wire and numbers from a chart file are untrusted. Use `get`,
`split_first_chunk`, `<[u8; N]>::try_from`, `checked_*`/`saturating_*`,
`i32::from_be_bytes`. Tests may unwrap. `unsafe` is forbidden workspace-wide.

**Logging** is the `log` crate. `error!`: the operation failed and the caller
is told as well. `warn!`: something the user should know or act on. `info!`:
what the instrument is doing, a line per step (the C driver's verbose log).
`debug!`: commands and replies. `trace!`: packets and hex dumps. The library
never prints.

**Time** comes from `Clock` only, so the simulated instrument runs a full page
read in milliseconds of real time. Never call `Instant::now()` or
`thread::sleep` outside `SystemClock`.

## 5. Errors

One public `dtp70::Error` (`#[non_exhaustive]`, `thiserror`), whose variants
say what kind of thing went wrong and carry typed detail. No numeric driver
codes. The only number that survives is the instrument's own status byte,
inside `InstrumentStatus`. The shape, to be refined by the code that raises
each:

| Variant | Meaning |
|---|---|
| `Transport(TransportError)` | USB failed: I/O error, timeout, short write, cancelled |
| `SessionDead` | A previous failure lost the framing; nothing more is sent. Power-cycle the instrument |
| `Protocol(ProtocolError)` | A reply that cannot be right: wrong length, oversized, out of sync |
| `Instrument { command, status }` | The instrument answered with a non-zero status |
| `Refused(Refusal)` | A guard refused a move or scan; nothing was sent. `Refusal` says which rule |
| `Chart(ChartError)` | The chart geometry failed a check; says which check and why |
| `Calibration(CalibrationError)` | Constants missing or implausible, lamp dim, dark reference, lamp reset, cool-down timeout |
| `Alignment(AlignmentError)` | No edge, mark not found, offset or skew beyond tolerance |
| `Measurement(MeasurementError)` | Empty patch, too few readings |
| `Aborted(AbortSource)` | Button hold, button press, the operator |
| `Sheet(SheetError)` | Lamp too hot to start, eject failed, page already read |
| `UnknownModel { reply }` | Not a DTP70 |

Every error's `Display` is a sentence a user can act on; the texts of
`../dtp70/docs/user-guide.md` section 9 are the starting point. Methods on
`Error` answer what callers branch on: `is_user_abort()`,
`is_session_dead()`, `is_retryable_by_reinserting()`.

The CLI uses `anyhow` (or equivalent) only in the binary's outermost layer,
for context on file and argument errors; the CLI library has its own
`thiserror` types.

## 6. Conventions

- The latest stable Rust (the workspace's `rust-version` is the current
  stable, 1.100, and moves with it; there is no older compiler to support).
  Use what the language and standard library now offer instead of the older
  idiom or a helper crate: let chains and `if let` guards, `let ... else`,
  const generics and `const fn`, inline `const` blocks, `impl Trait` in
  argument and return position, return-position `impl Trait` in traits,
  `async`-free blocking code, array and slice methods (`as_chunks`,
  `split_first_chunk`, `array::from_fn`, `iter::zip`, `array_windows` where
  stable), `std::sync::LazyLock`, `core::error::Error`, `#[expect]` with a
  reason, `#[diagnostic]` attributes, checked and strict integer arithmetic,
  `f64::midpoint`/`clamp`/`total_cmp`. When unsure whether something is
  stable, try it: the compiler says.
- Rust 2024, `cargo fmt` (100 columns), `cargo clippy --all-targets
  --all-features` clean under the workspace lints (pedantic, plus the
  no-panic lints) with no warnings. An `#[allow]`/`#[expect]` is local to one
  item and has a `reason = "..."`.
- Names follow the Rust API guidelines and are spelled out:
  `move_head_by`, not `mh`; `calibration_constants`, not `cc`. `i`, `x`, `y`
  where idiomatic. Wire mnemonics (`MH`, `AS`, `CS`) appear in doc comments
  and in the one place a command names its mnemonic.
- Every number with a meaning is a named `const` with its unit and what it is
  for in a doc comment. Where a limit is a safety choice of the driver rather
  than the instrument's, the comment says so in words.
- Every public item has a doc comment: what it does, what it **sends** and
  what **moves** if anything, units and ranges, `# Errors`. Private functions
  get one when the name does not say it all.
- Comments say what the code does and why, in plain sentences, no longer than
  the reader needs. They state the fact relied on rather than pointing at a
  page. They carry no reverse-engineering history and no comparison with the
  C driver or with X-Rite's software. What has **not** run on the instrument,
  or is assumed, is said in plain words ("never sent to the instrument",
  "assumed, not verified").
- Tests live next to the code (`#[cfg(test)] mod tests`) for pure modules and
  in `crates/*/tests/` when they drive the simulated instrument. Expected
  numbers come from the C project's tests or documents, with the source named
  in the test.
- No new dependency without a reason in the commit message. Prefer the
  standard library; prefer well-maintained, widely used crates.

## 7. The instrument is real

`cargo test` never opens a USB device: tests use `sim` only, and nothing in a
test touches `usb`. The built `dtp70` binary talks to the instrument; while
developing, run it only with `--help`, `--version` or against the simulated
instrument. Nothing is sent to the real unit without the owner's say.

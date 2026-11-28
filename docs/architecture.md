# Architecture

This is the design of the DTP70 driver: the crates, the modules, the types
the modules share and the conventions the code follows.

What the instrument needs (which bytes go on the wire, in which order, with
which timeouts, which moves are safe, and how raw counts become reflectance)
was worked out on one real unit. It is recorded in this repository and is
the **specification**: the command types and guards in the code, `docs/`,
and the golden fixtures in `crates/dtp70/tests/fixtures/` (streams recorded
from the unit, the exact command sequences of reference reads, and the exact
numerics on those streams). How the code is organised is free.

## 1. What is kept and what is free

Kept, because the instrument sees it or the measurement depends on it:

- every frame's bytes, the order of commands for a step, the timeouts, the
  waits, the retries (and the absence of retries);
- the set of commands that may be sent at all, with their exact parameter
  ranges, and the mechanical guards (`mechanism`);
- the dead-session rule (after a failure that loses the framing, nothing more
  is sent) and the rule that a frame is built whole and sent with one write;
- the numerics: calibration, raw counts to reflectance, alignment fit, patch
  cutting, health checks, in `f64`. The golden tests compare them bit for bit,
  so a change in the order of operations shows, except what comes out of the
  16 x 16 solve of the conversion (`nalgebra`'s LU decomposition), which they
  compare within a tolerance, since the golden values were computed with a
  different elimination. Bit-identical results are not a goal in themselves:
  what matters is that the instrument still reads as designed;
- user-visible behaviour of a read as `docs/reference.md` describes it.

Free: everything else. Module boundaries, type design, error representation,
ownership, how state is tracked, the public API, the command-line interface.
Status-code integers, out-parameters, sentinel values (-1 for unknown), flag
fields that are valid only when another flag is set, callback tables with a
`void *` context, hand-maintained tables that a type could replace,
`_new`/`_delete` pairs and printf-style logging are C answers to problems
Rust answers differently; do not write them.

A change to anything in the first list is a decision for the owner, never a
side effect of restructuring. The golden fixtures are regression tests: a
failing one means the behaviour changed, and a deliberate change re-baselines
it and says so in its commit.

X-Rite's own manuals for the instrument (the RCI command manual, the Target
Design Guide, the Target Definition Reference and the operator manual) are a
second source. They describe the vendor's host software, not the bytes on
USB: RCI is spoken by that software, and the instrument never sees it. What
they share with the wire is numbers and meanings: the status codes, the event
tokens, the parameters of the fixed locations, gauges and versions, the date
codes of the version strings, and the limits of a sheet and a chart. The
driver takes names, messages and documentation from them. Where they give a
different figure from one the unit was run with, the figure that was run
stays until the owner decides, and the comment at the constant gives both.
Where the owner has decided for the vendor's figure (the 381 mm longest
sheet, which replaced a 297 mm rule), the comment says that the figure has
not been run on the unit. Where the two figures mean different things, each
gets its own constant: the measuring spot is the vendor's 3.2 mm, and the
patch windows and the limits of the alignment offsets add to it a 0.2 mm
margin of the driver's choosing, which keeps the 3.4 mm that was run. The
manuals are X-Rite's property and are not in this repository.

## 2. Crates

| Crate | Kind | Contents |
|---|---|---|
| `dtp70` (`crates/dtp70`) | library | The driver. No file formats, no terminal, no colour science beyond reflectance. Feature `usb` (default): the nusb transport. Feature `sim`: the simulated instrument. Feature `test-hooks` (for this crate's integration tests only): makes `Instrument::set_y_ceiling` and `Instrument::with_reverse_moves` public |
| `dtp70-cli` (`crates/dtp70-cli`) | library + binary `dtp70` | The command: subcommands, making a chart from a `.ti1` (page layout, `.ti2`, PDF), the `.ti2` of a target printed without bars (`dtp70 target`), `.ti2` charts, `.ti3`/JSON/CSV output, colorimetry, the operator's console. The binary is a thin `main`; everything testable is in the library |

The driver crate is usable on its own: a program that wants reflectances
from a sheet needs only `dtp70`.

Making a chart (`dtp70 chart`, the CLI's `generate` module) keeps the layout
of the charts that were read on the unit (leader, lanes, bars, placement, as
`docs/reference.md` describes them). It lives in the CLI crate because it is
about paper and files, and the driver crate's `chart` module remains the judge
of what can be read: a chart is written only after its `.ti2` has been read back and every
sheet's grid has passed `Chart::check`. It opens no instrument. `dtp70 target` (the CLI's
`target` module) does the same for a target printed without bars: it adds the target's
measured geometry to the `.ti2` ArgyllCMS ships for it and checks the result with
`Chart::check` and `ChartAlignment::Patches`.

## 3. The driver crate, by layer

A module uses only modules above it in this list, with one exception: `error`
names types of the layers below it (the protocol's `Mnemonic` and
`InstrumentStatus`, the mechanism's `Refusal`, `usb`'s `UsbError`) because the
errors carry them; it uses no other code of theirs. Visibility: **pub** modules
are public (a program or a test may use them directly); **crate** modules are
internal, and what a user needs of them is re-exported at the crate root.

| Module | | Contents |
|---|---|---|
| `units` | pub | Newtypes for the quantities the driver computes with: ticks per axis, millimetres, head speed, temperature, wavelength/band. Scale factors (mm per tick) and the conversions between them |
| `geometry` | pub | Frames of reference in mm (instrument and chart; the simulated sheet declares its paper and pivot frames in `sim`) as sealed marker types; `Point<F>` and `Offset<F>` tagged with their frame (`ChartPoint` and `ChartOffset` are the chart's); the crate-internal `Rigid<From, To>`, the rotation and translation between two frames, with its inverse |
| `error` | pub | The error types (section 5) |
| `transport` | pub | `Transport` (write one whole frame or fail, a short write included; read one packet) and `Clock` (monotonic now, sleep): the driver's only way to the outside. `SystemClock`. `TransportError`, whose `Io` keeps the host's error (`IoError`) |
| `usb` (feature `usb`) | pub | `UsbTransport`: `Transport` over nusb. Device discovery by VID:PID 0765:D070 |
| `protocol` | pub | Pure, no I/O. `frame`: encoding a request, reassembling frames from 64-byte packets. `command`: every command the driver can send, as types (section 4). `status`: the instrument's status byte. `event`: unsolicited events |
| `link` | crate | `Link<T, C>`: owns the transport and the clock. One command/reply exchange, one stream exchange, event recording (`EventLog`, re-exported from `instrument`), stale-frame drain, the dead-session rule. The only code that calls `Transport`. Crate-private, so that nothing reaches the wire without the instrument's guards |
| `mechanism` | pub | What the driver knows about the mechanism (head position, whether the head may be at the optics cleaning position, sheet, lamp, tracked settings as typed `Setting`s) and the guards that decide, from that record alone, whether a move or scan may be sent. Pure: `Mechanism::check(&request) -> Result<(), Refusal>` (public) and the bookkeeping `apply_reply` and friends (crate-internal: only the instrument keeps the record) |
| `instrument` | pub | `Instrument<T, C>`: link + `Mechanism`. Every command goes through it: guard, send, reply, bookkeeping. One method per thing the instrument can do (`grip_sheet()`, `move_head_by()`, `scan_moving()`, ...), all guarded. Public for the simulated instrument's tests and for probes; what sets the guards' bounds (the Y ceiling, the reverse moves of a read, scoped by `with_reverse_moves`) is crate-internal |
| `operator`, `options` | pub | `Operator`: how the driver asks the application whether to start or abort. `Options`, `Tolerances`, `TriggerMode` |
| `session` | crate | Session start, identity and initialisation, LED, button, trigger wait, page start (lamp temperature, grip) and finish (lamp off, eject), the clean-up of a failed page, abort checks, close |
| `spectral` | pub | Pure maths: stream records, raw counts to reflectance, calibration maths, health and UV/backer evaluation. `Spectrum` |
| `calibration` | crate | Calibration constants read at start-up (`LoadedConstants`, re-exported); stationary and moving scans with the lamp clock; full and mid-page calibration; lamp cool-down; `CalibrationInfo` (re-exported) |
| `chart` | pub | `ChartGrid` and `ChartAlignment` (what the caller describes: the grid, and bars or a `PatchLayout` of each cell's expected level near 540 nm and the clear paper left of each row) and `Chart` (validated geometry with its alignment): the grid checks, the bar layout, the choice of the patch edges that stand in for bars (`chart::patches`, pure) and the marks the alignment reads, bars and patches alike (`chart::marks`, pure) |
| `align` | crate | Alignment scans, the edge rule, the coordinate mapping from chart mm to ticks, per-row offsets, all at the marks the chart gives (`chart::marks`), whatever is printed beside its grid |
| `scan` | crate | The page read: row head speed, row loop, run-up fit, sample checks, gaps, rescans, patch cutting (pure, `scan::cut`), MinReads, the error exit. `SheetReading` and `ReadInfo` (re-exported; a failed read's `ReadInfo` keeps what the read found up to the failure, the alignment's scans and offsets included) |
| `device` | crate | `Dtp70<T, C>`, the public face: start (or `open_usb`), identity, constants, options, chart check, the operator's head moves (`move_head_to_cleaning_position`, `ML 04`, and `park_head`, `ML 00`), `hold_sheet` giving a `HeldSheet` guard that reads and releases (and ejects, best-effort, when dropped, unless its last read failed: that read's error exit has ejected already), close |
| `sim` (feature `sim`) | pub | `SimulatedInstrument`: implements `Transport` and `Clock` with virtual time. Answers as the unit does, renders a chart for the scans, records every frame it receives, can inject faults |

`lib.rs` re-exports the public API so that users write `dtp70::Dtp70`,
`dtp70::ChartGrid`, `dtp70::Error`.

## 4. Design rules

**The allow list is the type system.** A command that may not be sent cannot
be written down: `protocol::command`
has one type (or enum variant) per permitted form, parameters are range-checked
newtypes (`Band`, `HeadSpeed`, `LedState`, `SampleCount`), and the write forms
of `SN`, `GG`, `UR`, `FS`, `LC`, `LW`, `SS` simply do not exist. Each command
knows its mnemonic, its payload encoding, whether it is a stream, its timeout
class and how its reply decodes into a typed value. A test lists every command
the crate can encode and compares mnemonic, payload length and ranges with a
table written out in the test, so that adding a command is a visible,
reviewed act.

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
factors. A point in mm carries its frame (instrument, chart, paper), and
moves to another frame only through a `Rigid` transform between the two. Durations are `std::time::Duration`. Where a newtype would be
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
what the instrument is doing, a line per step.
`debug!`: commands and replies. `trace!`: packets and hex dumps. The library
never prints.

**Time** comes from `Clock` only, so the simulated instrument runs a full page
read in milliseconds of real time. Never call `Instant::now()` or
`thread::sleep` outside `SystemClock`.

## 5. Errors

One public `dtp70::Error` (`#[non_exhaustive]`, `thiserror`), whose variants
say what kind of thing went wrong and carry typed detail. No numeric driver
codes. The only number that survives is the instrument's own status byte,
inside `InstrumentStatus`.

| Variant | Meaning |
|---|---|
| `Transport(TransportError)` | USB failed while a reply was due: I/O error, timeout, short write, disconnection. The session is dead. Made only by the link when it kills the session (no `From<TransportError>`) |
| `SessionDead(FatalError)` | An earlier failure lost the framing; nothing more is sent. Power-cycle the instrument |
| `Protocol(ProtocolError)` | A reply that cannot be right: framing lost or out of step (the session is dead), wrong length, oversized, an unexpected status |
| `Instrument { command, status }` | The instrument answered with a non-zero status |
| `Refused(Refusal)` | The allow list or a guard refused a move or scan; nothing was sent. `Refusal` says which rule |
| `Chart(ChartError)` | The chart geometry failed a check (which, and why), or a row does not fit the head's travel where the sheet lies |
| `Calibration(CalibrationError)` | Constants missing or implausible (`Constant` names which), lamp dim, dark reference, lamp reset, cool-down timeout, UV filter or backer not the one required |
| `Alignment(AlignmentError)` | No edge, mark not found, skew, forward offset or row offset beyond tolerance, an edge window outside the limits, head position mismatch, no `AF`, a chart position that maps to no finite number of ticks |
| `Measurement(MeasurementError)` | Empty patch, readings skipped, too few readings (`MinReads`), a stream with no reading after its header |
| `Aborted(AbortSource)` | Button press, button hold, the operator, a button that stays down |
| `Sheet(SheetError)` | Lamp too hot to start, eject failed, page already read |
| `UnknownModel { reply }` | Not a DTP70 |
| `Option(OptionError)` | A tolerance name or value, a head speed, or a trigger mode the operator cannot serve |
| `Usb(UsbError)` (feature `usb`) | The instrument could not be found or opened; nothing was sent |

Every error's `Display` is a sentence a user can act on. Methods on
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
  page. They carry no reverse-engineering history and no comparison with
  another implementation or with X-Rite's software. Everything is taken to work on the
  instrument unless shown otherwise, so nothing is marked as confirmed or as
  having run there. What has **not** run on the instrument, or is assumed, is
  said in plain words ("never sent to the instrument", "assumed, not
  verified").
- Tests live next to the code (`#[cfg(test)] mod tests`) for pure modules and
  in `crates/*/tests/` when they drive the simulated instrument. An expected
  number names its source in the test: a golden fixture in `tests/fixtures/`,
  a measurement on the unit, or a figure stated in `docs/`. Nothing outside
  this repository is cited.
- No new dependency without a reason in the commit message. Prefer the
  standard library; prefer well-maintained, widely used crates.

## 7. The instrument is real

`cargo test` never opens a USB device: tests use `sim` only, and nothing in a
test touches `usb`. The built `dtp70` binary talks to the instrument; while
developing, run it only with `--help`, `--version` or against the simulated
instrument. Nothing is sent to the real unit without the owner's say.

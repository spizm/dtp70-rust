# dtp70 reference

The details behind the [README](../README.md): every command and option, what
is sent to the instrument, the output formats and the exit statuses. The
design of the code is in [`architecture.md`](architecture.md).

## Building

Rust 1.100 or later (`rust-version` in `Cargo.toml` tracks the current stable).

```
cargo build --release -p dtp70-cli       # target/release/dtp70
cargo install --path crates/dtp70-cli    # into ~/.cargo/bin
cargo test --workspace --all-features    # device-free: simulated instrument only
```

The tests never open a USB device. The optional cargo feature `simulate` adds
a hidden `--simulate` flag that runs any subcommand against the simulated
instrument instead of USB (for demonstrations; the simulated instrument prints
the chart it is given, so a read of any chart works).

### Making a release

To make a release: set `version` in the root `Cargo.toml`, commit, and push a
tag `v` and that version (`git tag v0.2.0 && git push origin v0.2.0`).
`.github/workflows/release.yml` builds the five archives and publishes the
release; a tag with a suffix (`v0.2.0-rc.1`) makes a pre-release, and a tag
that is not the version in `Cargo.toml` publishes nothing. Run by hand, or on a
pull request that changes it, the workflow builds the archives as workflow
artifacts and publishes nothing.

### Access to the instrument

**macOS**: nothing to install. Another program that has the instrument open
(X-Rite's software, Argyll) stops `dtp70` opening it.

**Linux**: the instrument has no kernel driver, but its device node is owned by
root. `packaging/linux/70-dtp70.rules` gives the user at the local seat access
(the `uaccess` tag):

```
sudo cp packaging/linux/70-dtp70.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
```

then unplug the instrument and plug it in again. For a login that is not at
the local seat (ssh, a container), give the device to a group instead: add
`GROUP="plugdev", MODE="0660"` to the rule's line and add the user to that
group. A system with ArgyllCMS's `55-Argyll.rules` already has an entry for
the DTP70 and needs no second file. If `dtp70` says "permission denied" the
rule is not in force; "in use" means another program has the instrument.
*Not tried.*

**Windows**: the instrument has to be bound to the WinUSB driver, which
`dtp70` opens it through; X-Rite's driver and Argyll's `libusb0` driver do not
work. Bind WinUSB once with [Zadig](https://zadig.akeo.ie/): run it as
administrator, Options, List All Devices, pick the DTP70 (USB ID 0765 D070),
choose WinUSB as the target driver, Replace Driver. This **replaces** the
driver X-Rite's or Argyll's programs use for the instrument; to go back,
uninstall the device in Device Manager with "delete the driver software", and
unplug and replug the instrument. No signed INF is provided (the project has no
code-signing certificate). *Not tried.*

## Commands

```
dtp70 [-v|-vv|-vvv] [-q] <command>

  chart  <PATCHES.ti1> <CHART.ti2>   make a chart: the .ti2 and a PDF to print
  target <TARGET> <SOURCE.ti2> <CHART.ti2>
                                the chart of a target printed without alignment bars
  read   <CHART.ti2> <OUTPUT>   read a chart and write the result
  info                          print the instrument's identity, constants and settings
  list                          list the attached DTP70s without opening them
  eject                         eject a sheet an earlier run left in the instrument
  head clean                    move the head to the optics cleaning position
  head park                     move the head back home
```

`-v` (repeatable) and `-q` set what is shown on standard error: `-q` errors
only; the default adds warnings (`warning: ...`, every command's); `-v` adds a
line per step of the instrument; `-vv` every command and reply; `-vvv` every
USB packet. They work before or after the subcommand. `RUST_LOG` is not read. `dtp70 --help`,
`dtp70 <command> --help` and `dtp70 --version` touch neither a file nor USB;
`dtp70 chart` and `dtp70 target` read and write files and never open USB.

Which instrument, when several are attached (`read`, `info`, `eject`, `head`):
`--serial SERIAL`, or `--bus BUS --address N` as `dtp70 list` shows them.

### `dtp70 list`

Asks the operating system which DTP70s are attached; sends nothing and opens
nothing. One line each; `--json` for a JSON array of `{ "bus", "address",
"serial_number" }`. Exits with status 4 when there is none.

```
$ dtp70 list
bus 1 address 5 serial 002367
```

(An invented example: the bus names are the operating system's, so they differ
between systems.)

### `dtp70 info`

Opens the instrument, starts a session as a read does, prints what it found
and the settings the driver would read with, and closes the session. Starting
a session sends read-only queries, then `EP`, which moves the paper only if a
sheet was left gripped (not sent with `--no-init-eject`). `--json` prints
JSON. It takes the driver options of `read` (below) so that you can see their
effect, but not `--calstd`, which only changes what a read writes.

```
$ dtp70 info
Model:             DTP70
Firmware version:  X-Rite DTP70 Firmware Version: G718 (2006-07-18)
Boot version:      X-Rite DTP70 Boot Version: G718 (2006-07-18)
Serial number:     002367
Calibration constants:
  Scale factors (SF):         loaded
  Channel wavelengths (FS):   loaded
  Plaque reflectance (LW):    loaded
  Cross-talk matrix (GC):     loaded
  Lamp temperature (MT):      29.6 C
  Lamp on time (GG 00):       4562 s (1.3 h)
Tolerances:
  BarOffset       10
  PatchOffset     10
  ...
Head speed cap:      659 ticks/s
LED:                 used
Rescan rows:         yes
Start-up eject:      yes
Required UV index:   any
Required backer:     any
```

(This session is from the simulated instrument.) The date after each version
is the date code the version string ends in (`G718` is 18 July 2006), decoded
as the vendor documents it; it is left out when the string has none. `GG 00`
is the lamp's on time in seconds. With `--json`:
`model`, `firmware_version`, `firmware_date`, `boot_version`, `boot_date`,
`serial_number` (strings or `null`; the dates are ISO 8601), `constants` (`scale_factors`, `channel_wavelengths`,
`plaque_reflectance`, `cross_talk`, each `{ "loaded": true }` or `{ "loaded":
false, "reason": "..." }`; `lamp_temperature_c`, `lamp_usage` (the lamp's on time in seconds),
`lamp_on_hours` (the same in hours)), and `settings`
(`tolerances`: a list of `{ "name", "value" }`; `max_head_speed_ticks_per_second`,
`led`, `rescan_rows`, `eject_at_init`, `required_uv_index`, `required_backer`).

### `dtp70 eject`

Starts a session and ends it. Starting a session sends, in this order: `MN`;
`VI 01`, `VI 00` and `SN 00`; `SF`; `FS`, `LC` and `LW` once for each of the 16
bands; `UR 00` and `UR 01`; `GC` (the protected calibration blob, read in
pieces); `MT` and `GG 00` (all read-only queries); then `EP` (eject paper: the
one command that moves the paper, and it does nothing with an empty feeder);
then the settings `HS 1000`, `LM 1` and `SR 100`; then `IS 00` (LED idle). Ending
the session sends nothing more. The head is never moved, the lamp never lit and
nothing scanned. A test checks this list against what the simulated instrument
receives.

### `dtp70 head`

`dtp70 head clean` starts a session as `eject` does (so a sheet left gripped is
ejected first), sends `ML 04`, which moves the head to the optics cleaning
position at the centre of the measurement path, and ends the session with the
head left there. The lamp is not lit and nothing is scanned. It prints what
may now be done (see *Inside* under [At the instrument](#at-the-instrument)).

`dtp70 head park` starts a session the same way, sends `ML 00`, which moves the
head to its home position (the park every read ends with), and ends the
session.

Both refuse, with the head not moved and status 5, while a sheet may still be
gripped (every `EP` of the start-up eject failed). Run `dtp70 head park` after
the cleaning and before the next read: nothing else parks the head. Starting a
session does not, and a new session does not know where an earlier one left
it, so a read started with the head at the cleaning position would grip the
sheet with the head there (never tried). Whether switching the instrument off
and on parks the head is not known. Within one session the driver itself
refuses every scan and every move but `ML 00` after `ML 04`, until `ML 00` is
answered. `--no-led` sends no `IS`.

### `dtp70 chart`

```
dtp70 chart [options] PATCHES.ti1 CHART.ti2
```

Makes a chart from a patch set. `PATCHES.ti1` is the file ArgyllCMS's `targen`
writes: `COLOR_REP`, and a first table with `SAMPLE_ID`, the device values in
percent and (as `targen` writes them) the expected `XYZ_X`, `XYZ_Y`, `XYZ_Z`.
A patch may not have the `SAMPLE_ID` 0, which marks a padding patch that a read
leaves out of its result.
Two files are written, both to temporary files first and then renamed, so that
either both are written or neither is. A file of either name that exists is not
replaced unless `--force` is given: a chart made again has its patches in
another order, and sheets printed from the old one could not be read with it.

- `CHART.ti2`, which `dtp70 read` reads the sheets with: the patches in the
  `.ti1`'s order with the name of each one's place (`SAMPLE_LOC`), and the
  layout (`XY_ORIGIN`, `XY_PASS_INCREMENT`, `XY_STEP_INCREMENT`,
  `XY_SHEET_SIZE`, `STEPS_IN_PASS`, `PASSES_IN_STRIPS2`), with the keywords
  `printtarg` carries over from the `.ti1` (white point, ink limits, step
  counts);
- the PDF to print, `CHART.pdf` unless `--pdf FILE` names another: a page per
  sheet.

It opens no instrument. Before anything is written, the `.ti2` is read back as
`dtp70 read` reads it and every sheet's grid is put through the driver's checks.

| Option | Meaning |
|---|---|
| `-p`, `--paper SIZE` | `letter` (the default), `legal`, `a4`, `a5`, or `WIDTHxLENGTH` in mm: the sheet as it is fed, short edge first. 88.9 to 225 mm wide, 139.7 to 381 mm long; trim larger paper |
| `--patch-size MM` | The side of a patch, 6 to 20 mm; 10 by default |
| `--margin MM` | What the printer leaves unprinted at the paper's edges; 6 by default |
| `--no-random` | Place the patches in the order of the `.ti1` (its first patch is `A1`) |
| `--seed N` | The number the random order is made from, 0 to 2147483647; by default one made from the time. The `.ti2`'s `RANDOM_START` records it, and the same number, patch set and layout give the same chart |
| `--pdf FILE` | Where the PDF goes |
| `-f`, `--force` | Replace `CHART.ti2` and the PDF if they exist |

**The sheet.** This layout is the one that has been read on the instrument:

- a grid of square patches without gaps, passes (columns, lettered) across the
  sheet and steps (rows) along it;
- an alignment bar one patch wide touching the grid on each side, black beside
  rows 1, 3, 5, ... and paper beside the others;
- at least 40 mm of paper above the grid with nothing printed in it;
- below the grid the pass letters and a page label (chart name, sheet number,
  how to print and feed it, the random start, the date), ending `--margin`
  above the trailing edge;
- at least 10 mm (or `--margin`, if that is more) of clear paper outside each
  bar.

As many passes and steps as the paper takes are used: 17 x 22 patches of 10 mm
on Letter (`XY_ORIGIN` -82.95 47.7, the layout read on the instrument), 17 x 24
on A4 (-80 46.5), 7 x 11 patches of 20 mm on Letter (-60 52.7); the A4 and 20
mm layouts have not been printed and read. The grid is centred unless that puts
the right bar's centre more than 80 mm from the sheet's centre line (the head's
reach ends about 105 mm right of it); it is then moved left as far as the left
lane allows. If the right bar's centre would still be more than 90 mm out,
passes are left out until it is not (on paper wider than A4: 17 passes of 10 mm
on a 225 mm sheet, where 18 fit between the lanes). A last sheet has only the
passes it needs, at the left where the other sheets have their first passes,
with the right bar straight after them; the cells its last pass does not need
stay paper.

**Colour.** The patches are in the device's own colour space, with no profile
in the file: `DeviceRGB` for `RGB` and `iRGB` patch sets, `DeviceCMYK` for
`CMYK` and `CMY`, `DeviceGray` for `K` and `W`. The bars and labels are the
black of that space: black ink alone for `CMYK`; for `CMY` all three inks, as
much of each as the patch set's `TOTAL_INK_LIMIT` allows. Patch sets of other inks
(`CMYKOG` and the like) are refused. A calibration (`printtarg -K`/`-I`) is
not applied.

**Printing.** Print at exactly 100 %: no "fit to page", no shrinking to the
printable area. The driver takes every patch's position from the `.ti2`, and a
scaled print puts the bars and patches elsewhere. Switch colour management off
in the print dialogue and the driver (or print through a tool made for
profiling targets), so that the numbers of the file reach the printer as they
are. Feed each sheet printed side up, top edge first.

*The PDF this command writes has not yet been printed and read on the
instrument.* Its geometry is the layout that has been (the `.ti2` keywords for
Letter and A4 are the same numbers), the file passes `qpdf --check`, and its
pages have been looked at as rendered by Ghostscript.

### `dtp70 target`

```
dtp70 target [options] i1-scan-1.4 SOURCE.ti2 CHART.ti2
```

Makes the chart of a target printed without alignment bars (see
[Charts without alignment bars](#charts-without-alignment-bars)) from the
`.ti2` ArgyllCMS ships for it. The one target it knows is `i1-scan-1.4`, the
GretagMacbeth Eye-One (i1) Scan Target 1.4, whose `.ti2` is ArgyllCMS's
`ref/i1_RGB_Scan_1.4.ti2`. It opens no instrument.

`CHART.ti2` has the source's patches as they are (ids, locations, device
values, expected XYZ) and its keywords, with `DESCRIPTOR`, `ORIGINATOR` and
`TARGET_INSTRUMENT` replaced and the layout added: `XY_ORIGIN`,
`XY_PASS_INCREMENT`, `XY_STEP_INCREMENT`, `DTP70_ALIGNMENT "PATCHES"` and
`DTP70_LEFT_MARGIN`. The source must be the target's: 18 steps (the letters
A to R) of 16 passes (the numbers 1 to 16), one patch at each location from
A1 to R16 as the file's own index patterns spell them, with `XYZ_` fields;
anything else is refused with what does not match (exit status 3). Before it is written, the chart is read back as
`dtp70 read` reads it and put through the driver's checks, which refuse a
mounting that leaves less than the 30.5 mm leader. `CHART.ti2` is not
replaced unless `--force` is given.

| Option | Meaning |
|---|---|
| `--grid-top MM` | The grid's top edge from the leading edge of the sheet fed; by default the target's recommended mounting (40 for `i1-scan-1.4`) |
| `--grid-left MM` | The grid's left edge from the sheet's centre line, negative to the left; by default the recommended mounting (-76.2 for `i1-scan-1.4`, the grid centred) |
| `-f`, `--force` | Replace `CHART.ti2` if it exists |

**The i1 Scan Target.** Its grid is 16 patches of 27 points (9.525 mm)
across by 18 of 34 points (11.994 mm) along, 152.4 x 215.9 mm, the patches
touching. On the one target measured (a 300 dpi scan), the paper is about
193 x 265 mm; with the R end leading, 22 mm of paper lie ahead of the grid,
28.4 mm left of it and 12.4 mm right of it; the letter labels run 1 to 12 mm
right of the grid on every row, and the title lies from 5 mm left of the grid
beside the last seven rows (G to A). The chart reads it **R end first,
printed side up**: the left margin is then clear where the X origin is taken,
and the letter labels lie on the side the read never scans across an edge.
`DTP70_LEFT_MARGIN` is 25 mm beside rows R to H and 4.5 mm beside G to A.

22 mm of paper ahead of the grid is less than the instrument's 30.5 mm: once
it has gripped a sheet, the instrument reads no nearer its leading edge than
about 29 mm (Y 274 ticks after `GP`, which the driver never feeds back past),
so the first row's top edge could not be scanned. The target is fed on a
**carrier**: a longer sheet (A4, or Letter with the
target overhanging its end by a few mm) with the target taped to it:

- square to the carrier's edges, within 0.5 degrees (1.7 mm over the
  target's width): the read refuses a sheet turned more than 1 degree;
- its R edge 18 mm behind the carrier's leading edge, which puts the grid top
  40 mm from it (`--grid-top`); the alignment finds the grid within about
  10 mm of that along the feed (20 mm on its second try);
- its grid centred on the carrier (`--grid-left`): on a Letter carrier, the
  target's left (title) edge 3.4 mm from the carrier's left edge. The
  alignment finds the grid within about 10 mm of where the chart puts it
  across the feed. A target centred on the carrier instead puts the grid
  8 mm right of the centre line: give `--grid-left -68.2`; its rows then
  reach close to the head's travel, and their run-up is shortened;
- taped at the back, or at its right side or trailing end: no tape, card or
  mark within 28 mm left of the grid or in the 20 mm ahead of it;
- target and carrier together at most 0.36 mm thick, the thickest medium the
  instrument takes. If they are thicker, butt a strip of paper against the
  target's leading edge instead and tape the joint at the back.

Fed bare, the target could not be read: once it has gripped the sheet, the
head saw row R's first patch already, and the top edge never came under it.
Taped to a Letter carrier it was read whole, with UV excluded detected, the
sheet turned 0.22 degrees and every row's offset within 0.45 mm. The `XY_`
position must be within about 10 mm of where the read finds the grid along
the feed; where it is not, the read stops at the page alignment with no edge
or with a rotation over 1 degree, and `-vv` logs where each top-edge scan
found its edge.

### `dtp70 read`

```
dtp70 read [options] CHART.ti2 OUTPUT
```

What it does, in order:

1. Reads the `.ti2` and derives the sheets. A chart it cannot read, an output
   path it cannot create (it creates and removes a new temporary file next to
   `OUTPUT` to find out) or that is a directory, an `OUTPUT.partial` left by an
   earlier read without `--resume` (or `--discard-partial`), a `--resume` that
   does not fit and a sheet whose grid the driver refuses are all reported
   before the instrument is opened (exit status 3).
2. Opens the instrument and starts a session (see `eject` for what that sends).
3. For each sheet, prints chartread's prompt and waits for the sheet to be
   started with the instrument's button or Return/space:

   ```
   Please insert sheet 1 of 3 into the instrument's feeder,
   printed side up, top edge first, then
   press the instrument's button or hit return to continue, Esc or 'q' to give up
   ```

   Esc or `q` give up. The sheet is gripped and read (the head and the paper
   move, the lamp is lit); "Sheet 1 of 3 read OK" follows, then the
   wrong-sheet check (below), and the sheet is ejected. An eject that fails
   there is not offered for retry: the error is shown and the read ends, and
   closing the session tries the eject once more.
4. After the last sheet, "Please remove the last sheet from the instrument", the
   session is closed (lamp off, LED idle) and `OUTPUT` is written, to a new
   temporary file next to it first (`OUTPUT.XXXXXX.tmp`, flushed to the disk)
   and then renamed, so it is never half a file. If `OUTPUT` cannot be written
   then, the readings are kept in `OUTPUT.partial` (a later `--resume` writes
   `OUTPUT` without reading anything), or, if that cannot be written either,
   in a new file `OUTPUT.rescued.ti3` in the current directory; the message
   says where (exit status 9).

An example, against the simulated instrument:

```
$ dtp70 read calsheet.ti2 calsheet.ti3
Please insert sheet 1 of 1 into the instrument's feeder,
printed side up, top edge first, then
press the instrument's button or hit return to continue, Esc or 'q' to give up
Sheet 1 of 1 read OK

Please remove the last sheet from the instrument
Wrote calsheet.ti3 (84 patches)
```

**After an error** (no edge found, a patch with no readings, the button pressed
during the read, ...) the error is shown as `chartread` shows it, and the sheet
has been ejected:

```
Got 'Measurement misread' (No alignment edge found - is the chart printed at 100% scale and fed top edge first?) error.
If the sheet has been ejected, insert it again before retrying.
Hit Esc or 'q' to give up, 's' to skip this sheet, any other key to retry:
```

Any other key reads the sheet again (put it back in the feeder first; the sheet
is gripped at once, with no new trigger); `s` leaves the sheet out and goes on
with the next; Esc or `q` give up. A **dead session** (a lost reply: the
communication failed) is not offered for retry: the instrument must be switched
off and on again.

**Wrong sheet**: all pages of a chart look alike to the instrument, so after
each sheet of a multi-sheet chart the measured L\* is correlated with the
`.ti2`'s expected L\* of every page. A sheet that matches another page better by
0.05 or more, or repeats an earlier sheet (mean |dL\*| below 1 over at least 10
patches), is reported:

```
Sheet 1 looks like page 2, not page 1 (L* correlation with the .ti2 -0.344, with page 2 1.000).
Hit 'r' to read sheet 1 again, Esc or 'q' to give up, any other key to keep these values:
```

The check needs the `.ti2`'s `XYZ_` fields, which `dtp70 chart` carries over
from the `.ti1` (and `printtarg` writes).

**Misregistration**: after every sheet of a chart with expected XYZ, its
measured L\* is also correlated with the expected L\* of the cells one row
and one column away from where each patch was read. If one of those fits
better by 0.2 or more, a warning says the sheet may have been read a row or
column off (a sheet fed wrongly, or a chart whose `XY_` position is wrong);
the readings are kept. The expected values of a chart made from a `targen`
patch set correlate only 0.7 to 0.99 with a correct read, so the check
compares the positions rather than judge the correlation itself; read one row
off, the shifted fit is near 1 and the own fit near 0 or below.

**Stopping, resuming and single sheets.** A read that ends before the chart is
complete (you gave up, you skipped a sheet, or `--sheet` left sheets out) writes
no `OUTPUT`. If it read at least one sheet, the complete sheets in hand go to
`OUTPUT.partial` (always a `.ti3`). `--resume` takes the sheets in
`OUTPUT.partial` and reads the others; when every sheet is in hand `OUTPUT` is
written and the partial file removed. `--sheet N` starts at sheet N (the sheets
from N on are read even if the partial file holds them). While `OUTPUT.partial`
exists, a read without `--resume` refuses to start (exit status 3), so that it
cannot replace the sheets in it; `--discard-partial` deletes it (once the chart
and `OUTPUT` have been checked, before the instrument is opened) and reads the
chart from the start.

The partial file must be of the chart as it is now. It carries the keyword
`DTP70_CHART_FINGERPRINT`, `v1:` and 16 hexadecimal digits: a 64-bit FNV-1a hash
of the chart's `COLOR_REP`, device field names, steps per pass, passes of each
sheet, grid (`XY_` values), every patch's `SAMPLE_ID`, `SAMPLE_LOC` and device
values (6 significant digits, as the `.ti3` writes them) and the reading order.
`--resume` refuses a file whose fingerprint is not the chart's. A partial file
without the keyword (a `.ti3` from another program) is still checked: its
`COLOR_REP` and device fields must be the chart's, and every patch, matched by
`SAMPLE_LOC` with the same `SAMPLE_ID`, must have the chart's device values to
the file's 6 significant digits. The partial file must also hold the same
calibration standard as the run.

**Options**

| Option | Effect |
|---|---|
| `--format ti3\|json\|csv` | The format of `OUTPUT`. Default: from its extension (`.ti3`, `.json`, `.csv`, in any case), else `ti3` |
| `--calstd XRDI\|XRGA\|GMDI` | The calibration standard of the spectra and XYZ written, named in any case. Default: `ARGYLL_XCALSTD` if it is exactly one of the three (anything else is ignored with a warning), else `XRDI`, the instrument's own, unconverted. The instrument is taken to measure to XRDI (assumed, not verified) |
| `-s, --sheet N` | Start at sheet N |
| `-r, --resume` | Take the sheets in `OUTPUT.partial` |
| `--discard-partial` | Delete an existing `OUTPUT.partial` and read the chart from the start |
| `--max-head-speed N` | Cap the row scan head speed, 50 to 1000 ticks/s. Default 659. 1000 gives 1 or 2 readings per 10 mm patch instead of 3, and about twice the scatter |
| `--expected-reads N` | The tolerance `ExpectedReads`, 1 to 50 |
| `--min-reads N` | The tolerance `MinReads`, a whole number from 1 to 50 |
| `--tolerance NAME=VALUE` | Any of the ten vendor tolerances (`BarOffset`, `PatchOffset`, `BarLocation`, `PatchLocation`, `PatchExclusion`, `MinReads`, `ExpectedReads`, `HeadSlowdown`, `RecalTime`, `InitRecalTime`); repeatable. Each has a range the driver enforces |
| `--no-rescan` | Do not scan a row again when a patch got no readings |
| `--no-led` | Never send `IS`: the LED is left as it is (the button still works) |
| `--no-init-eject` | Do not send `EP` at the start: assume no sheet is in the instrument. Use it only with the feeder empty: a sheet left gripped by an earlier run would get the first sheet's grip on top of it, which has never been tried on the instrument |

**Keys.** At a prompt a single key is read without Return (the terminal is put
in raw mode, and restored on every way out of the program, an error or a panic
included). Return or space starts a sheet, as the instrument's button does; Esc
or `q` at a sheet prompt gives up. While a sheet is read, Esc or `q` abort it:
the lamp is switched off, the sheet ejected, and the error prompt asks what to
do; other keys typed during a read are dropped, and so are keys typed before a
question. At the error prompt and the wrong-sheet question any other printable
key or Return is the "any other key" answer. Ctrl-C and `Ctrl-\` give up
wherever they are typed (see below); Ctrl-D is the end of the input, which gives
up. Every other control key (Ctrl-Z among them), Alt chords, arrows, function
keys, Tab and Backspace are ignored: the prompt goes on waiting.

**Piped input.** If standard input is not a terminal, what is piped in is read
as keys, in order, each kept for the prompt it answers:
`printf '\n\n\n' | dtp70 read ...` starts three sheets. While a sheet is read,
only an Esc or `q` that comes next in the input is taken, and it aborts that
sheet. Once the input has ended, a question (after an error, about a wrong
sheet) is answered by giving up, but a sheet prompt waits for the instrument's
button, without end: `dtp70 read ... < /dev/null` reads every sheet with the
button alone. Ctrl-C or `SIGTERM` stops such a wait.

**Signals.** While `read`, `info`, `eject` or `head` runs, Ctrl-C (`SIGINT`), `Ctrl-\`
(`SIGQUIT`), `SIGTERM` and `SIGHUP` do not end the program at once. Before the
instrument is opened the command stops with nothing sent; once it is open, the
signal is answered like Esc at the next poll (a row being scanned finishes
first) and every later question gives up, the session is closed (lamp off, a
held sheet ejected, LED idle), the sheets read are kept in `OUTPUT.partial`,
and the program ends with status 7. A second interrupt does not end it either:
it prints, once, that the program stops as soon as the instrument is released.
From just before the session starts until it is closed, Ctrl-Z (`SIGTSTP`) is
ignored: a stopped program would leave the instrument with nobody reading it.
On Windows, Ctrl-C, Ctrl-Break and `SIGTERM` are handled so; closing the
console window is not (*not tried*). `list` opens nothing and keeps the default
actions.

If the program fails inside (a panic), the terminal is restored before the
message is printed, and a sheet being read is released as the stack unwinds
(lamp off, sheet ejected); the session is not closed, so the LED is not set
idle.

### Charts without alignment bars

A chart printed without the bars `dtp70 chart` lays out, such as a scanner
target, can be read if its `.ti2` describes it (`dtp70 target` writes such a
`.ti2` for the i1 Scan Target):

- `DTP70_ALIGNMENT "PATCHES"` (absent, or `"BARS"`: the chart has bars);
- the `XY_` keywords as for any chart: `XY_ORIGIN` the centre of the first
  patch in reading order. A **negative** `XY_STEP_INCREMENT` y means the
  steps run toward the leading edge, a negative `XY_PASS_INCREMENT` x that
  the passes run right to left; every sheet of such a chart must be full;
- `DTP70_LEFT_MARGIN`: the clear paper left of the grid beside each row, mm,
  one number for every row or one per row from the leading edge (labels and
  titles beside the grid are not in the `.ti2`);
- the `XYZ_X`, `XYZ_Y` and `XYZ_Z` fields: each patch's level near 540 nm,
  the alignment's wavelength, is estimated as the green of linear sRGB from
  its expected XYZ (D50, Bradford), over the paper's Y
  (`APPROX_WHITE_POINT`'s Y, else 90). Y alone misjudges saturated colours: a
  pink reads far darker at 540 nm than its Y says.

The read is the same as for a chart with bars, with the marks taken from the
patches. The top edge of the first row is found at the dark patches (level
0.4 or less) of each half of the row whose patch in the second row is
clearly lighter, outermost first, up to 8 a side, and only by a scan that
starts lighter than it ends. A scan that starts on the paper above the grid
finds the top edge; one that starts inside the first row, short of the paper
(the grid nearer the leading edge than the chart says), starts on the dark
patch with only lighter ones after it and finds no edge, so the read stops
instead of reading the chart a row off. The
grid's left edge at the first row's centre line, scanned both ways as the left
bar's outer edge is, gives the X origin and the forward offset. Before each
later row, the Y offset is measured across the boundary between that row and
the one before in the column nearest the end the last row finished at whose
two patches differ enough ((darker + 0.05) at most half of (lighter + 0.05));
before every second row, the X offset at the grid's left edge, where the
row's first patch is dark and 3.4 mm of the margin are clear. The rows run
from half a pitch left of the grid to half a pitch right of it, as they run
between the bars' centres. The paper above the grid must be clear for 20 mm.

Before anything is sent, the chart is refused (exit status 3) if a half of the
first row has no dark patch with a clearly lighter patch below it, if the first row's patches within 11.6 mm of the
grid's left edge are not all dark or the margin beside it is narrower than
that, or if a row has no column whose boundary with the row before differs
enough; the message names which.

*Not yet run on the instrument:* the choice of top-edge probes by the patch
below them (the read of the i1 Scan Target above probed any dark patch of
the first row).

## At the instrument

What the operator needs to know, from the instrument's manuals.

**Charts.** The instrument takes sheets 88.9 to 225 mm wide and 139.7 to
381 mm long (320 mm if the chart is aligned once on a bar and not row by row),
on media 0.08 to 0.36 mm thick. Leave at least 30.5 mm (32 mm is
recommended) above the first row, so that the instrument keeps its grip on the
sheet while it scans it, and at least 6.35 mm on the other three sides. A
target with less paper above its patches is fed taped to a longer carrier
sheet (see [`dtp70 target`](#dtp70-target)).
Patches are at least 6 mm square; patches under 10 mm need an alignment column
on both sides of the grid, black and white alternating with the top one black,
as `dtp70 chart` lays out. The driver accepts a chart whose last row plus
6.5 mm reaches at most 381 mm from the leading edge, the longest sheet the
instrument takes, and patches of 6 to 20 mm. Sheets longer than A4 (297 mm)
have not yet been read with this driver. The instrument works at 10 to 35 C.

**Loading.** Put the sheet in the centre of the tray, patches up, and push it
in until it stops against the feed rollers. Thick stock may need a little
pressure; curled paper goes in with a side-to-side motion.

**Button.** Pressing it while a sheet is read cancels the page and ejects the
sheet. Pressing and holding it (about 3 to 5 seconds) ejects the sheet,
returns the head to its home position and resets the indicator to amber: do
this to clear a jammed sheet. Never move the reading head by hand: it damages
the transport.

**Inside.** The UV filter lever and the white calibration reference are behind
the front cover, and are reached with the head at the centre of the path, the
optics cleaning position: `dtp70 head clean` puts it there and `dtp70 head
park` brings it back. The lever on the right is "UV excluded", which the
calibration detects as UV index 1; on the left, the factory setting, it is "UV
included", index 0. The
optics glass is cleaned from below with the head there, the instrument switched
off and its power disconnected, and the head left where it is. Never move the
head by hand.

## Output formats

All three hold the same values: the patches that were read, in the chart's
order, padding patches (`SAMPLE_ID` 0) left out. Spectra are reflectance in
percent, 16 bands, 400 to 700 nm in 20 nm steps, in the calibration standard
chosen. XYZ is D50, the CIE 1931 2 degree observer, in percent with Y = 100
for a perfect diffuser and negative values set to 0, computed from the spectrum
as Argyll's `xsp2cie` does. The `.ti3` rounds to 6 significant digits, as
Argyll does; JSON and CSV keep every digit.

### `.ti3`

A `.ti3` can serve as the reference values of a scanner target in
ArgyllCMS's `scanin` (where a `.cie` file goes): `scanin` matches its patches
to the `.cht` by `SAMPLE_LOC`, so the numeric `SAMPLE_ID`s of a target's
`.ti2` do no harm.

The CGATS file `chartread` writes: identifier `CTI3`, the same keywords in the
same order (`DESCRIPTOR`, `ORIGINATOR`, `CREATED`, `DEVICE_CLASS`, the chart's
`SINGLE_DIM_STEPS` and ink limits, `COLOR_REP` with `_XYZ` added,
`TARGET_INSTRUMENT`, `DEVCALSTD`, `SPECTRAL_BANDS`, `SPECTRAL_START_NM`,
`SPECTRAL_END_NM`) and the fields `SAMPLE_ID`, `SAMPLE_LOC`, the chart's device
fields, `XYZ_X`, `XYZ_Y`, `XYZ_Z`, `SPEC_400` to `SPEC_700`. Given the readings
of a chart measured on the instrument, the writer reproduces the file chartread
wrote from them byte for byte (a test on five charts, the Letter calibration
chart among them). It differs from chartread's file in `ORIGINATOR` (`"dtp70"`)
and in leaving out a calibration table of the `.ti2`, which is warned about.
`CREATED` is the machine's local time (UTC where the time zone cannot be
found), without a zone, as `chartread` writes it.

### JSON

One document, pretty printed, UTF-8, ending in a newline:

```json
{
  "schema": "dtp70-measurement",
  "schema_version": 1,
  "originator": "dtp70",
  "instrument": "X-Rite DTP70",
  "created": "2026-11-24T12:00:00+01:00",
  "calibration_standard": "XRDI",
  "units": { "xyz": "percent, D50, ...", "spectrum": "percent reflectance" },
  "chart": {
    "color_rep": "iRGB",
    "device_fields": ["RGB_R", "RGB_G", "RGB_B"],
    "patch_count": 84,
    "sheet_count": 1,
    "steps_per_pass": 6,
    "keywords": [{ "name": "SINGLE_DIM_STEPS", "value": "11" }]
  },
  "spectral": { "band_count": 16, "wavelengths_nm": [400.0, 420.0, "..."] },
  "patches": [
    {
      "id": "1",
      "location": "A1",
      "device": { "RGB_R": 100.0, "RGB_G": 100.0, "RGB_B": 100.0 },
      "xyz": { "x": 91.58, "y": 94.98, "z": 78.37 },
      "spectrum": [94.99, 94.97, "..."]
    }
  ]
}
```

- `schema` and `schema_version` identify the document; the version changes when a
  field is removed or changes meaning.
- `created` is the machine's local time with its offset from UTC (ISO 8601;
  `+00:00` where the time zone cannot be found). The `.ti3`'s `CREATED` is the
  same wall-clock time without the offset.
- `chart.keywords` lists the chart's keywords a `.ti3` carries over
  (`SINGLE_DIM_STEPS`, `COMP_GREY_STEPS`, `MULTI_DIM_STEPS`,
  `FULL_SPREAD_PATCHES`, the ink limits) as `{ "name", "value" }` objects in
  the `.ti3`'s order, values as text; absent ones are left out. It is a list so
  that the order is kept and a name could repeat; as in the `.ti3`, a keyword
  the chart repeats is carried once, with its first value.
- `chart.patch_count` is the number of the chart's patches without the padding
  patches (`SAMPLE_ID` 0), which are never written: the length of `patches`.
- `device` maps each device field of the chart to the patch's value, in the
  chart's units, in the chart's field order.
- `spectrum` has `spectral.band_count` elements, one for each of
  `spectral.wavelengths_nm`.

### CSV

One header row and a row per patch, comma separated, `\n` line ends, fields
quoted only when they must be:

```
SAMPLE_ID,SAMPLE_LOC,RGB_R,RGB_G,RGB_B,XYZ_X,XYZ_Y,XYZ_Z,SPEC_400,SPEC_420,...,SPEC_700
```

The columns are the `.ti3`'s: the patch's id and location, the chart's device
fields in the chart's order, XYZ, then the 16 reflectances. CSV has no place for
the file's metadata (calibration standard, time); use JSON or `.ti3` when that
matters.

## Exit status

| Status | Meaning |
|---|---|
| 0 | Done: the result or the chart is written, or the instrument was listed, described or ejected, or the head moved |
| 1 | An internal error of the program (please report it) |
| 2 | Bad command line, or an option value the driver or a chart's layout refuses |
| 3 | The chart, the patch set, the partial file or an output path cannot be used (an `OUTPUT.partial` left without `--resume` included); nothing was read or made. Found before the instrument is opened, except a sheet too wide for the head's travel, which is found once the session has started |
| 4 | No instrument could be opened or initialised (none attached, no permission, not a DTP70), or `list` found none |
| 5 | An instrument or measurement error ended the read, and you gave up after it; or the session of `info` or `eject` could not be closed; or `head` could not move the head |
| 6 | Communication with the instrument failed: switch it off and on again |
| 7 | You gave up (`q`, Esc, or the instrument's button), or the program was interrupted (Ctrl-C, `Ctrl-\`, `SIGTERM`, `SIGHUP`); the instrument was released first |
| 8 | The chart is not complete (a sheet was skipped, or `--sheet` left sheets out); the sheets read are in `OUTPUT.partial` |
| 9 | Sheets were read but the result or the partial file could not be written (the message says where the readings were kept, if anywhere); or `chart` could not write its files |

Errors are printed on standard error as `dtp70: message`. What the operator was
already told in the dialogue (giving up, an incomplete chart) is not repeated.

## Licence

GPL-3.0-or-later; see `LICENSE`. The `XRGA`/`GMDI` conversion is derived from
ArgyllCMS `spectro/xrga.c`, Copyright 2016 Graeme W. Gill, GPL version 2 or
later, used here under version 3. The program may be run by a program of any
licence as a separate process; it may not be linked into one that is not
GPL-compatible.

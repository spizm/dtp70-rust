# dtp70

[![ci](https://github.com/spizm/dtp70-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/spizm/dtp70-rust/actions/workflows/ci.yml)
[![License: GPL-2.0-or-later](https://img.shields.io/badge/license-GPL--2.0--or--later-blue.svg)](LICENSE)

Read printed color charts on an **X-Rite DTP70** (DTP-70) chart-reading
spectrophotometer and build ICC printer profiles with
[ArgyllCMS](https://www.argyllcms.com/), on macOS, Linux and Windows.

ArgyllCMS does not support the DTP70 on its own, and `dtp70` fills that
gap. It takes the place of `printtarg` and `chartread`: it lays out the
patches `targen` makes as a PDF to print, reads the printed sheets on the
instrument, and writes the `.ti3` file that `colprof` turns into a profile.
It is a single program with nothing else to install (no libusb needed).

The driver underneath is a Rust library, the `dtp70` crate in
[`crates/dtp70`](crates/dtp70), for programs that want to talk to the
instrument themselves; [`docs/architecture.md`](docs/architecture.md)
describes it.

> **Status:** used with a DTP70 on macOS. Linux and Windows builds are provided
> but have not been tried on the instrument yet. Charts from `dtp70 chart` use
> the layout that has been read on the instrument, but its PDFs have not yet
> been printed and read.

## Install

1. Download the archive for your system from the
   [Releases](https://github.com/spizm/dtp70-rust/releases) page:

   | System | Archive |
   |---|---|
   | macOS (Apple silicon or Intel) | `dtp70-vX.Y.Z-universal-apple-darwin.tar.gz` |
   | Linux, x86-64 | `dtp70-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz` |
   | Linux, 64-bit ARM (Raspberry Pi 4/5) | `dtp70-vX.Y.Z-aarch64-unknown-linux-musl.tar.gz` |
   | Windows 10+, x86-64 | `dtp70-vX.Y.Z-x86_64-pc-windows-msvc.zip` |
   | Windows on ARM | `dtp70-vX.Y.Z-aarch64-pc-windows-msvc.zip` |

2. Unpack it and put `dtp70` (or `dtp70.exe`) somewhere on your `PATH`, such as
   `/usr/local/bin`.

3. Let your system talk to the instrument:

   - **macOS:** nothing to set up. If macOS refuses to run a file downloaded
     with a browser, clear its quarantine flag:

     ```bash
     xattr -d com.apple.quarantine /usr/local/bin/dtp70
     ```

   - **Linux:** install the udev rule from the archive, then unplug and
     replug the instrument. (Skip this if Argyll's `55-Argyll.rules` is
     already installed.)

     ```bash
     sudo cp 70-dtp70.rules /etc/udev/rules.d/
     ```

     ```bash
     sudo udevadm control --reload-rules
     ```

   - **Windows:** bind the instrument to the WinUSB driver once with
     [Zadig](https://zadig.akeo.ie/): run it as administrator, choose
     *Options > List All Devices*, pick the DTP70 (USB ID `0765 D070`), select
     *WinUSB* and click *Replace Driver*. This replaces the driver used by
     X-Rite's software and Argyll's own `chartread`.

4. Check that the instrument is found (this sends nothing to it):

   ```bash
   dtp70 list
   ```

Close any other program that uses the instrument (X-Rite's software, Argyll)
before running `dtp70`.

**Building from source** instead needs the latest stable Rust:

```bash
cargo install --git https://github.com/spizm/dtp70-rust dtp70-cli
```

## Make a printer profile

You need ArgyllCMS installed for steps 1 and 5. The example profiles an RGB
printer on US Letter (8.5 x 11 in) paper; the files are named `mypaper`.

1. **Make the patch set:**

   ```bash
   targen -v -d 2 -f 748 mypaper
   ```

   (`-d 2` is an RGB printer, `-d 4` CMYK; `-f` is the number of patches. A
   Letter sheet holds 374 patches, so 748 fills two sheets.)

2. **Lay it out for the DTP70** (add `-p a4` for A4 paper):

   ```bash
   dtp70 chart mypaper.ti1 mypaper.ti2
   ```

   This writes `mypaper.ti2` and `mypaper.pdf`, one page per sheet.

3. **Print `mypaper.pdf`** at exactly 100% (no "fit to page") with color
   management turned off, and let it dry.

4. **Read it:**

   ```bash
   dtp70 read mypaper.ti2 mypaper.ti3
   ```

   For each sheet, put it in the feeder printed side up, top edge first, and
   press the instrument's button (or Return). If a sheet misreads, you are
   offered a retry. If you stop part-way, run the same command with
   `--resume` later to read the remaining sheets.

5. **Build the profile:**

   ```bash
   colprof -v -D "My printer, my paper" -q m mypaper
   ```

   The profile is `mypaper.icc`.

**Jammed sheet:** hold the instrument's button for 3 to 5 seconds, or run
`dtp70 eject`. Never move the reading head by hand.

## Command-line options

```
dtp70 [-v | -q] <command> [options]
```

| Command | What it does |
|---|---|
| `dtp70 chart PATCHES.ti1 CHART.ti2` | Make a chart to print: `CHART.ti2` and `CHART.pdf` (opens no instrument) |
| `dtp70 read CHART.ti2 OUTPUT` | Read a chart and write the measurements |
| `dtp70 target i1-scan-1.4 SOURCE.ti2 CHART.ti2` | Make the chart of a target printed without alignment bars, here the i1 Scan Target 1.4, from ArgyllCMS's `.ti2` for it (opens no instrument) |
| `dtp70 list` | List the attached DTP70s (sends nothing to them) |
| `dtp70 info` | Show the instrument's model, firmware, serial number and calibration state |
| `dtp70 eject` | Eject a sheet left in the instrument |
| `dtp70 head clean` | Move the head to the cleaning position (to clean the optics or switch the UV filter) |
| `dtp70 head park` | Move the head back home; run this after cleaning |

`dtp70 --help` and `dtp70 <command> --help` show the full help.

### Options for `chart`

| Option | Effect |
|---|---|
| `-p`, `--paper SIZE` | `letter` (default), `legal`, `a4`, `a5`, or `WIDTHxLENGTH` in mm, short edge first. 88.9 to 225 mm wide, 139.7 to 381 mm long |
| `--patch-size MM` | Patch size, 6 to 20 mm (default 10). Smaller patches fit more on a sheet |
| `--margin MM` | How much your printer leaves unprinted at the paper's edges (default 6) |
| `--pdf FILE` | Write the PDF here instead of `CHART.pdf` |
| `-f`, `--force` | Replace an existing chart and PDF. Sheets printed from the old chart can't be read with the new one |
| `--no-random` | Keep the patches in the `.ti1`'s order instead of shuffling them |
| `--seed N` | Shuffle from this number, so the same inputs give the same chart |

### Options for `target`

| Option | Effect |
|---|---|
| `--grid-top MM` | Where the target's grid starts, from the leading edge of the sheet fed (default: the target's recommended mounting, 40 for the i1) |
| `--grid-left MM` | Where its left edge is, from the sheet's centre line (default: the recommended mounting, -76.2 for the i1: centred) |
| `-f`, `--force` | Replace an existing chart |

The i1 Scan Target has too little paper ahead of its patches for the
instrument to grip it while it reads the first row, so it is fed taped to a
longer carrier sheet, R end first; see
[`dtp70 target`](docs/reference.md#dtp70-target). It has been read this way
on the instrument.

### Options for `read`

| Option | Effect |
|---|---|
| `--format ti3\|json\|csv` | Output format. Default: taken from the `OUTPUT` extension, otherwise `ti3` |
| `--calstd XRDI\|XRGA\|GMDI` | Calibration standard of the output. Default: `$ARGYLL_XCALSTD` if set, otherwise `XRDI` (the instrument's own) |
| `-r`, `--resume` | Continue an interrupted read using the sheets saved in `OUTPUT.partial` |
| `--discard-partial` | Delete `OUTPUT.partial` and start the chart over |
| `-s N`, `--sheet N` | Start at sheet N |

### Instrument selection (`read`, `info`, `eject`, `head`)

Only needed with more than one DTP70 attached.

| Option | Effect |
|---|---|
| `--serial SERIAL` | Use the instrument with this serial number |
| `--bus BUS --address N` | Use the instrument at this USB location, as `dtp70 list` shows it |

### Messages (all commands)

| Option | Effect |
|---|---|
| `-q`, `--quiet` | Errors only |
| `-v`, `--verbose` | Show each step of the instrument; `-vv` adds every command, `-vvv` every USB packet |

### Other options

| Option | Commands | Effect |
|---|---|---|
| `--json` | `list`, `info` | Print JSON instead of text |
| `--no-led` | all but `list` | Leave the instrument's LED alone |
| `--max-head-speed N` | `read`, `info` | Cap the scan speed, 50 to 1000 (default 659). Faster means fewer readings per patch |
| `--no-rescan` | `read`, `info` | Do not rescan a row when a patch got no readings |
| `--min-reads N`, `--expected-reads N`, `--tolerance NAME=VALUE` | `read`, `info` | Adjust the instrument's reading tolerances (advanced) |
| `--no-init-eject` | `read`, `info` | Skip the eject at start-up; only with the feeder empty |

The output formats, exit statuses and every other detail are in
[`docs/reference.md`](docs/reference.md).

## Licence

GPL-2.0-or-later; see `LICENSE`.

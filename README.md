# dtp70

Read printed color charts on an **X-Rite DTP70** and build ICC printer
profiles with [ArgyllCMS](https://www.argyllcms.com/).

`dtp70` takes the place of Argyll's `chartread` for the DTP70: it reads a chart
made with `printtarg`, sheet by sheet, and writes the `.ti3` file that
`colprof` turns into a profile. It is a single program with nothing else to
install (no Argyll or libusb needed to run it).

> **Status:** used with a DTP70 on macOS. Linux and Windows builds are provided
> but have not been tried on the instrument yet.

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

You need ArgyllCMS installed for steps 1, 2 and 5. The example profiles an RGB
printer on US Letter (8.5 x 11 in) paper; the chart is named `mypaper`.

1. **Make the patch set:**

   ```bash
   targen -v -d 2 -f 836 mypaper
   ```

   (`-d 2` is an RGB printer, `-d 4` CMYK; `-f` is the number of patches.)

2. **Lay it out for the DTP70** (`-i 70` is what matters; use `-p A4` for
   A4 paper):

   ```bash
   printtarg -v -i 70 -p Letter -t 300 mypaper
   ```

   This writes `mypaper.ti2` and the chart as 300 dpi TIFF image(s) to print.

3. **Print the chart** with color management turned off, at 100% scale, and
   let it dry.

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

**Chart tips:** sheets must be 89 to 225 mm wide and 140 to 381 mm long.
`printtarg -i 70` lays the patches out the way the instrument needs.

**Jammed sheet:** hold the instrument's button for 3 to 5 seconds, or run
`dtp70 eject`. Never move the reading head by hand.

## Command-line options

```
dtp70 [-v | -q] <command> [options]
```

| Command | What it does |
|---|---|
| `dtp70 read CHART.ti2 OUTPUT` | Read a chart and write the measurements |
| `dtp70 list` | List the attached DTP70s (sends nothing to them) |
| `dtp70 info` | Show the instrument's model, firmware, serial number and calibration state |
| `dtp70 eject` | Eject a sheet left in the instrument |
| `dtp70 head clean` | Move the head to the cleaning position (to clean the optics or switch the UV filter) |
| `dtp70 head park` | Move the head back home; run this after cleaning |

`dtp70 --help` and `dtp70 <command> --help` show the full help.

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

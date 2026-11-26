//! `dtp70 chart` end to end: the files it writes from the patch sets of the
//! C project's charts (`../dtp70/chart/`, made with `targen`), and a read of
//! the chart it made on the simulated instrument.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::assert_is_empty,
    reason = "tests"
)]

mod common;

use common::flow::{Work, printing, run_command};
use dtp70_cli::chart::Chart;
use dtp70_cli::connect::SimConnect;
use dtp70_cli::console::{Key, ScriptedConsole};
use dtp70_cli::error::{CliError, ExitStatus, InputError};

/// Runs `dtp70 chart ARGS...`; no instrument is opened.
fn chart(args: &[&str]) -> common::flow::Run {
    let mut full = vec!["chart"];
    full.extend(args);
    let run = run_command(&full, SimConnect::new(), ScriptedConsole::new());
    assert_eq!(run.connect.starts() + run.connect.listings(), 0, "the instrument was touched");
    run
}

fn fixture(name: &str) -> String {
    common::path(name).to_str().unwrap().to_owned()
}

#[test]
fn the_test_patch_set_is_laid_out_on_letter() {
    // ../dtp70/chart/test400: 400 iRGB patches. The Letter layout is 17 passes of 22
    // steps with XY_ORIGIN "-82.950000 47.700000" (../dtp70/docs/chart-format.md
    // section 5). The fixture's .ti2 is printtarg's chart of the same patch set under an
    // earlier rule (16 + 3 passes): the patches, the steps and the geometry along the
    // feed are compared with it.
    let work = Work::new();
    let run =
        chart(&["-p", "letter", "--seed", "214", &fixture("test400.ti1"), &work.arg("c.ti2")]);
    run.result.as_ref().unwrap();
    assert_eq!(work.listing(), ["c.pdf", "c.ti2"]);

    let made = Chart::parse(&work.read("c.ti2")).unwrap();
    let theirs = Chart::parse(&common::read("test400.ti2")).unwrap();
    assert!(made.warnings().is_empty(), "{:?}", made.warnings());
    assert_eq!(made.steps(), theirs.steps());
    assert_eq!(made.sheets().len(), 2);
    for (ours, theirs) in made.sheets().iter().zip(theirs.sheets()) {
        assert_eq!((ours.grid.steps, ours.grid.pass_increment_x_mm), (22, 10.0));
        assert_eq!(ours.grid.origin_y_mm, theirs.grid.origin_y_mm);
        assert_eq!(ours.grid.step_increment_y_mm, theirs.grid.step_increment_y_mm);
    }
    assert_eq!(made.sheets()[0].grid.origin_x_mm, -82.95);
    assert_eq!((made.sheets()[0].pass_count, made.sheets()[1].pass_count), (17, 2));
    // The patches are the .ti1's, in its order, with its values.
    assert_eq!(made.color_rep(), theirs.color_rep());
    assert_eq!(made.device_fields(), theirs.device_fields());
    assert_eq!(made.patches().len(), 400);
    for (ours, theirs) in made.patches().iter().zip(theirs.patches()) {
        assert_eq!(
            (&ours.id, &ours.device_values, ours.expected_xyz),
            (&theirs.id, &theirs.device_values, theirs.expected_xyz)
        );
    }

    let pdf = std::fs::read(work.path("c.pdf")).unwrap();
    assert!(pdf.starts_with(b"%PDF-1.6\n") && pdf.ends_with(b"%%EOF\n"));
    let said = run.said();
    for line in [
        "400 patches (iRGB, printed as DeviceRGB) on paper of 215.9 x 279.4 mm:\n",
        "  10 mm patches, 17 passes x 22 steps on a full sheet, 2 sheets (passes: 17, 2)\n",
        "  patches in random order (--seed 214 makes this chart again)\n",
        "Print the PDF at exactly 100% (no \"fit to page\") with colour management off",
    ] {
        assert!(said.contains(line), "{line:?} not in\n{said}");
    }
    assert!(run.console.warned().is_empty());
}

#[test]
fn a_cmyk_patch_set_with_spacer_tables_is_laid_out() {
    // ../dtp70/chart/ramps: 176 CMYK patches and targen's two further tables.
    let work = Work::new();
    let run = chart(&[
        "--paper",
        "LETTER",
        "--patch-size",
        "20",
        "--no-random",
        "--pdf",
        &work.arg("print.pdf"),
        &fixture("cmyk-ramps.ti1"),
        &work.arg("ramps.ti2"),
    ]);
    run.result.as_ref().unwrap();
    assert_eq!(work.listing(), ["print.pdf", "ramps.ti2"]);
    let made = Chart::parse(&work.read("ramps.ti2")).unwrap();
    assert_eq!(made.color_rep(), "CMYK");
    assert_eq!(made.device_fields(), ["CMYK_C", "CMYK_M", "CMYK_Y", "CMYK_K"]);
    // 7 passes of 11 on a sheet: 176 patches are 16 passes.
    let passes: Vec<usize> = made.sheets().iter().map(|sheet| sheet.pass_count).collect();
    assert_eq!(passes, [7, 7, 2]);
    assert_eq!(made.sheets()[0].grid.origin_x_mm, -60.0);
    assert_eq!(made.sheets()[0].grid.origin_y_mm, 52.7);
    assert_eq!(made.patches()[0].location, "A1");
    assert_eq!(made.reading_order(), (0..176).collect::<Vec<_>>());
    assert!(run.said().contains("printed as DeviceCMYK"));
    assert!(run.said().contains("  patches in the order of the .ti1\n"));
}

#[test]
fn the_chart_made_is_read_on_the_simulated_instrument() {
    let work = Work::new();
    let made = chart(&["-p", "a4", &fixture("test400.ti1"), &work.arg("c.ti2")]);
    made.result.as_ref().unwrap();
    let text = work.read("c.ti2");
    // The time of the run made the order; it is in the chart.
    assert!(text.contains("\nRANDOM_START \""));

    // A4: 17 passes of 24 steps; 400 patches are one full sheet and one pass.
    let console = ScriptedConsole::new().start(Key::Enter).start(Key::Enter);
    let read =
        run_command(&["read", &work.arg("c.ti2"), &work.arg("out.ti3")], printing(&text), console);
    read.result.as_ref().unwrap();
    let result = work.read("out.ti3");
    assert!(result.contains("\nNUMBER_OF_SETS 400\n"), "{}", &result[..600]);
    assert!(result.contains("\nTARGET_INSTRUMENT \"X-Rite DTP70\"\n"));
    assert!(!work.exists("out.ti3.partial"));
    assert!(read.console.warned().is_empty(), "{:?}", read.console.warned());
}

#[test]
fn the_same_seed_writes_the_same_files() {
    let work = Work::new();
    for name in ["a.ti2", "b.ti2"] {
        chart(&["--seed", "5", &fixture("test400.ti1"), &work.arg(name)]).result.unwrap();
    }
    assert_eq!(work.read("a.ti2"), work.read("b.ti2"));
    let pdf =
        |name: &str| String::from_utf8_lossy(&std::fs::read(work.path(name)).unwrap()).into_owned();
    // The page label and the title carry the chart's name; nothing else differs.
    assert_eq!(pdf("a.pdf").replace("(a ", "(b ").replace("(a)", "(b)"), pdf("b.pdf"));
    chart(&["--force", "--seed", "6", &fixture("test400.ti1"), &work.arg("a.ti2")]).result.unwrap();
    assert_ne!(work.read("a.ti2"), work.read("b.ti2"));
}

#[test]
fn a_layout_that_cannot_be_made_is_a_usage_error() {
    let work = Work::new();
    for (args, text) in [
        (vec!["-p", "297x420"], "paper of 297 x 420 mm cannot be used"),
        (vec!["--patch-size", "5"], "a patch size of 5 mm is out of range (6 to 20 mm)"),
        (vec!["--margin=-1"], "a margin of -1 mm is out of range (0 to 50 mm)"),
        (vec!["-p", "89x200", "--patch-size", "20", "--margin", "25"], "is too narrow for"),
    ] {
        let mut full = args.clone();
        let (patches, output) = (fixture("test400.ti1"), work.arg("c.ti2"));
        full.extend([patches.as_str(), output.as_str()]);
        let run = chart(&full);
        let error = run.error();
        assert!(matches!(error, CliError::Usage(_)), "{error:?}");
        assert_eq!(error.status(), ExitStatus::Usage);
        assert!(error.to_string().contains(text), "{error}");
    }
    assert!(work.listing().is_empty());
}

#[test]
fn a_patch_set_that_cannot_be_used_writes_nothing() {
    let work = Work::new();
    let output = work.arg("c.ti2");
    // Not there.
    let run = chart(&[&work.arg("none.ti1"), &output]);
    assert!(matches!(run.error(), CliError::Input(InputError::File(_))), "{:?}", run.error());
    // A chart, not a patch set.
    let run = chart(&[&fixture("test400.ti2"), &output]);
    assert_eq!(run.error().status(), ExitStatus::Input);
    assert!(run.error().to_string().ends_with("not a .ti1 file (it starts with CTI2, not CTI1)"));
    // More inks than a print file's colour spaces carry.
    let six =
        common::read("cmyk-ramps.ti1").replacen("COLOR_REP \"CMYK\"", "COLOR_REP \"CMYKOG\"", 1);
    let run = chart(&[&work.write("six.ti1", &six), &output]);
    assert!(run.error().to_string().contains("COLOR_REP \"CMYKOG\" cannot be printed"));
    assert_eq!(work.listing(), ["six.ti1"]);
}

#[test]
fn the_three_files_must_be_three() {
    let work = Work::new();
    let patches = work.write("set.ti1", &common::read("test400.ti1"));
    let run = chart(&[&patches, &patches]);
    assert!(matches!(run.error(), CliError::Input(InputError::SameFile { .. })));
    assert_eq!(run.error().status(), ExitStatus::Input);
    let run = chart(&["--pdf", &patches, &patches, &work.arg("c.ti2")]);
    assert!(matches!(run.error(), CliError::Input(InputError::SameFile { .. })));
    let chart_path = work.arg("c.ti2");
    let run = chart(&["--pdf", &chart_path, &patches, &chart_path]);
    assert!(matches!(run.error(), CliError::Input(InputError::SameFile { .. })));
    // A directory is not replaced.
    std::fs::create_dir(work.path("dir.ti2")).unwrap();
    let run = chart(&[&patches, &work.arg("dir.ti2")]);
    assert!(matches!(run.error(), CliError::Input(InputError::OutputNotAFile { .. })));
    // The patch set is as it was and nothing else was written.
    assert_eq!(work.read("set.ti1"), common::read("test400.ti1"));
    assert_eq!(work.listing(), ["dir.ti2", "set.ti1"]);
}

#[test]
fn a_patch_set_without_expected_xyz_is_made_with_a_warning() {
    let work = Work::new();
    let patches = work.write(
        "plain.ti1",
        "CTI1\nCOLOR_REP \"K\"\nNUMBER_OF_FIELDS 2\nBEGIN_DATA_FORMAT\nSAMPLE_ID GRAY_K\n\
         END_DATA_FORMAT\nNUMBER_OF_SETS 3\nBEGIN_DATA\n1 0\n2 50\n3 100\nEND_DATA\n",
    );
    let run = chart(&["--no-random", &patches, &work.arg("k.ti2")]);
    run.result.as_ref().unwrap();
    let warned = run.console.warned();
    assert_eq!(warned.len(), 1);
    assert!(warned[0].contains("has no XYZ_X, XYZ_Y and XYZ_Z fields"), "{warned:?}");
    let made = Chart::parse(&work.read("k.ti2")).unwrap();
    assert_eq!(made.device_fields(), ["GRAY_K"]);
    assert!(!made.has_expected_xyz());
    let pdf = String::from_utf8_lossy(&std::fs::read(work.path("k.pdf")).unwrap()).into_owned();
    // No ink, half, full: white, mid grey, black.
    for grey in ["1.00000 g\n", "0.50000 g\n", "0.00000 g\n"] {
        assert!(pdf.contains(grey), "{grey:?}");
    }
}

#[test]
fn a_file_that_cannot_be_written_is_reported_without_mention_of_readings() {
    let work = Work::new();
    let run = chart(&[&fixture("test400.ti1"), &work.arg("no-such-directory/c.ti2")]);
    let error = run.error();
    assert!(matches!(error, CliError::NotWritten(_)), "{error:?}");
    assert_eq!(error.status(), ExitStatus::OutputNotWritten);
    let text = error.to_string();
    assert!(text.contains("no-such-directory") && !text.contains("readings"), "{text}");
    assert_eq!(work.listing(), [] as [String; 0]);
}

#[test]
fn a_chart_that_exists_is_not_replaced_without_force() {
    let work = Work::new();
    let (patches, output) = (fixture("test400.ti1"), work.arg("c.ti2"));
    chart(&["--seed", "1", &patches, &output]).result.unwrap();
    let (ti2, pdf) = (work.read("c.ti2"), std::fs::read(work.path("c.pdf")).unwrap());

    // Made again, the patches would be in another order than on the printed sheets.
    let run = chart(&["--seed", "2", &patches, &output]);
    assert!(matches!(run.error(), CliError::Input(InputError::OutputExists { .. })));
    assert_eq!(run.error().status(), ExitStatus::Input);
    assert!(run.error().to_string().contains("--force"), "{}", run.error());
    // The PDF alone is enough to refuse.
    std::fs::remove_file(work.path("c.ti2")).unwrap();
    let run = chart(&["--seed", "2", &patches, &output]);
    assert!(
        matches!(run.error(), CliError::Input(InputError::OutputExists { path }) if path.ends_with("c.pdf"))
    );
    assert_eq!(work.listing(), ["c.pdf"]);
    assert_eq!(std::fs::read(work.path("c.pdf")).unwrap(), pdf);

    chart(&["-f", "--seed", "2", &patches, &output]).result.unwrap();
    assert_ne!(work.read("c.ti2"), ti2);
    assert_eq!(work.listing(), ["c.pdf", "c.ti2"]);
}

#[test]
fn two_names_for_one_new_file_are_refused() {
    let work = Work::new();
    let patches = fixture("test400.ti1");
    // Neither file exists yet: the same file by another spelling, and by the case of
    // its letters, which is one file on many file systems.
    for pdf in [work.arg("C.TI2"), format!("{}/./c.ti2", work.arg(""))] {
        let run = chart(&["--pdf", &pdf, &patches, &work.arg("c.ti2")]);
        assert!(
            matches!(run.error(), CliError::Input(InputError::SameFile { .. })),
            "{pdf}: {:?}",
            run.error()
        );
    }
    assert_eq!(work.listing(), [] as [String; 0]);
}

#[test]
fn when_one_file_cannot_be_written_neither_is() {
    let work = Work::new();
    // The PDF's directory does not exist; the chart's does.
    let run = chart(&[
        "--pdf",
        &work.arg("no-such-directory/c.pdf"),
        &fixture("test400.ti1"),
        &work.arg("c.ti2"),
    ]);
    assert!(matches!(run.error(), CliError::NotWritten(_)), "{:?}", run.error());
    assert_eq!(work.listing(), [] as [String; 0]);
}

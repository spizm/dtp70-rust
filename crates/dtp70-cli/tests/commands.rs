//! `dtp70 info`, `list`, `eject` and `head` against the simulated instrument.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::assert_is_empty,
    reason = "tests"
)]

mod common;

use common::flow::run_command;
use dtp70::sim::{Sheet, SimulatedInstrument};
use dtp70_cli::cli::Cli;
use dtp70_cli::connect::SimConnect;
use dtp70_cli::console::ScriptedConsole;
use dtp70_cli::error::{CliError, ExitStatus};

use clap::CommandFactory;

#[test]
fn info_prints_the_identity_the_constants_and_the_settings() {
    let run = run_command(&["info"], SimConnect::new(), ScriptedConsole::new());
    run.result.as_ref().unwrap();
    let said = run.said();
    for line in [
        "Model:             DTP70\n",
        "Firmware version:  X-Rite DTP70 Firmware Version: G718 (2006-07-18)\n",
        "Boot version:      X-Rite DTP70 Boot Version: G718 (2006-07-18)\n",
        "Serial number:     002367\n",
        "Initialised:       yes\n",
        "  Scale factors (SF):         loaded\n",
        "  Cross-talk matrix (GC):     loaded\n",
        "  BarOffset       10\n",
        "  RecalTime       12\n",
        "Head speed cap:      659 ticks/s\n",
        "LED:                 used\n",
        "Rescan rows:         yes\n",
        "Start-up eject:      yes\n",
        "Required UV index:   any\n",
        "Required backer:     any\n",
    ] {
        assert!(said.contains(line), "{line:?} not in\n{said}");
    }
    assert!(said.contains("  Lamp on time (GG 00):       45"), "{said}");
    assert!(said.contains(" s (1.") && said.contains(" h)\n"), "{said}");
    // The session was opened and closed, and nothing mechanical happened but the start-up eject.
    let commands = run.commands();
    assert_eq!(commands.first().map(String::as_str), Some("MN"));
    assert_eq!(commands.last().map(String::as_str), Some("IS 0"));
    for forbidden in ["GP", "MS", "CS", "AS", "MH", "LP 1"] {
        assert!(!commands.iter().any(|c| c.starts_with(forbidden)), "{forbidden} in {commands:?}");
    }
    assert_eq!(run.connect.starts(), 1);
}

#[test]
fn info_shows_the_options_it_was_given() {
    let run = run_command(
        &[
            "info",
            "--max-head-speed",
            "500",
            "--min-reads",
            "2",
            "--no-led",
            "--no-rescan",
            "--no-init-eject",
            "--tolerance",
            "RecalTime=30",
        ],
        SimConnect::new(),
        ScriptedConsole::new(),
    );
    run.result.as_ref().unwrap();
    let said = run.said();
    assert!(said.contains("Head speed cap:      500 ticks/s"), "{said}");
    assert!(
        said.contains("  MinReads        2\n") && said.contains("  RecalTime       30\n"),
        "{said}"
    );
    assert!(
        said.contains("LED:                 never set") && said.contains("Rescan rows:         no"),
        "{said}"
    );
    assert!(said.contains("Start-up eject:      no"), "{said}");
    let commands = run.commands();
    assert!(!commands.iter().any(|c| c.starts_with("IS") || c == "EP"), "{commands:?}");
}

#[test]
fn info_as_json() {
    let run = run_command(&["info", "--json"], SimConnect::new(), ScriptedConsole::new());
    run.result.as_ref().unwrap();
    let json: serde_json::Value = serde_json::from_str(&run.said()).unwrap();
    assert_eq!(json["model"], "DTP70");
    assert_eq!(json["serial_number"], "002367");
    assert_eq!(json["firmware_date"], "2006-07-18");
    assert_eq!(json["boot_date"], "2006-07-18");
    assert_eq!(json["initialised"], true);
    assert_eq!(json["constants"]["scale_factors"], serde_json::json!({ "loaded": true }));
    assert!(json["constants"]["lamp_temperature_c"].is_f64());
    let seconds = json["constants"]["lamp_usage"].as_u64().unwrap();
    let hours = json["constants"]["lamp_on_hours"].as_f64().unwrap();
    assert!(seconds >= 4562 && (hours - seconds as f64 / 3600.0).abs() < 1e-9, "{json}");
    let tolerances = json["settings"]["tolerances"].as_array().unwrap();
    assert_eq!(tolerances.len(), 10);
    assert_eq!(tolerances[0], serde_json::json!({ "name": "BarOffset", "value": 10.0 }));
    assert_eq!(json["settings"]["max_head_speed_ticks_per_second"], 659);
    assert_eq!(json["settings"]["led"], true);
    assert!(json["settings"]["required_uv_index"].is_null());
}

#[test]
fn list_names_the_instruments_without_opening_them() {
    let run = run_command(&["list"], SimConnect::new(), ScriptedConsole::new());
    run.result.as_ref().unwrap();
    assert_eq!(run.said(), "bus simulated address 1 serial SIM0001\n");
    assert_eq!((run.connect.listings(), run.connect.starts()), (1, 0));
    assert!(run.commands().is_empty());

    let run = run_command(&["list", "--json"], SimConnect::new(), ScriptedConsole::new());
    let json: serde_json::Value = serde_json::from_str(&run.said()).unwrap();
    assert_eq!(
        json,
        serde_json::json!([{ "bus": "simulated", "address": 1, "serial_number": "SIM0001" }])
    );
}

#[test]
fn a_listed_instrument_can_be_selected_by_serial_or_location() {
    for selector in [vec!["--serial", "SIM0001"], vec!["--bus", "simulated", "--address", "1"]] {
        let mut args = vec!["info"];
        args.extend(selector);
        let run = run_command(&args, SimConnect::new(), ScriptedConsole::new());
        run.result.as_ref().unwrap();
    }
    let run =
        run_command(&["info", "--serial", "OTHER"], SimConnect::new(), ScriptedConsole::new());
    assert_eq!(run.error().status(), ExitStatus::NoInstrument);
    let message = run.error().to_string();
    assert!(
        message.contains("serial number OTHER was not found") || message.contains("OTHER"),
        "{message}"
    );
    assert!(run.commands().is_empty());
}

#[test]
fn eject_clears_a_gripped_sheet_and_sends_what_its_help_says() {
    let sim = SimulatedInstrument::builder().gripped(Sheet::letter()).build();
    assert!(sim.gripped_sheet().is_some());
    let run =
        run_command(&["eject"], SimConnect::with_instrument(sim.clone()), ScriptedConsole::new());
    run.result.as_ref().unwrap();
    assert!(sim.gripped_sheet().is_none(), "the sheet was ejected");
    assert_eq!(
        run.said(),
        "The eject was sent and the session closed: a sheet the instrument held, if any, has been ejected.\n"
    );
    assert!(sim.violations().is_empty() && sim.breaches_of_guards().is_empty());

    // The help names exactly the commands that were sent, in order.
    let commands = run.commands();
    let mut command = Cli::command();
    let help = command.find_subcommand_mut("eject").unwrap().render_long_help().to_string();
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut mnemonics: Vec<&str> = Vec::new();
    for sent in &commands {
        let mnemonic = sent.split_whitespace().next().unwrap();
        if !mnemonics.contains(&mnemonic) {
            mnemonics.push(mnemonic);
        }
    }
    assert_eq!(
        mnemonics,
        [
            "MN", "VI", "SN", "SF", "FS", "LC", "LW", "UR", "GC", "MT", "GG", "EP", "HS", "LM",
            "SR", "IS"
        ]
    );
    let mut from = 0;
    for mnemonic in &mnemonics {
        let at = help[from..].find(&format!("`{mnemonic}")).unwrap_or_else(|| {
            panic!("`{mnemonic}` is not named, in order, in the help of eject:\n{help}")
        });
        from += at + 1;
    }
    assert_eq!(commands.iter().filter(|c| c.as_str() == "EP").count(), 1);
    assert_eq!(commands.iter().filter(|c| c.starts_with("IS")).count(), 1);
    // No head move, scan, lamp or grip.
    for forbidden in ["GP", "MS", "CS", "AS", "MH", "LP"] {
        assert!(!mnemonics.contains(&forbidden), "{forbidden}");
    }
}

#[test]
fn eject_without_the_led_sends_no_is() {
    let run = run_command(&["eject", "--no-led"], SimConnect::new(), ScriptedConsole::new());
    run.result.as_ref().unwrap();
    assert!(!run.commands().iter().any(|c| c.starts_with("IS")));
}

#[test]
fn a_failed_session_start_is_the_no_instrument_status() {
    use dtp70::sim::{Injection, Trigger};
    let sim = SimulatedInstrument::new();
    sim.inject(
        Trigger::next(dtp70::protocol::command::Mnemonic::Mn),
        Injection::Payload(b"DTP41".to_vec()),
    );
    let run = run_command(&["info"], SimConnect::with_instrument(sim), ScriptedConsole::new());
    assert!(matches!(run.error(), CliError::NoInstrument(_)));
    assert_eq!(run.error().status(), ExitStatus::NoInstrument);
    assert!(run.error().to_string().contains("Not a DTP70"), "{}", run.error());
}

#[test]
fn an_interrupt_before_the_instrument_is_opened_sends_nothing() {
    for command in ["info", "eject"] {
        let run =
            run_command(&[command], SimConnect::new(), ScriptedConsole::new().interrupt_after(0));
        assert!(
            matches!(run.error(), CliError::Interrupted { instrument_opened: false }),
            "{command}: {:?}",
            run.error()
        );
        assert_eq!(run.error().status(), ExitStatus::UserAbort);
        assert!(!run.error().is_reported(), "main says why it stopped");
        assert_eq!(run.connect.starts(), 0);
        assert!(run.commands().is_empty());
        assert!(run.said().is_empty());
    }
}

#[test]
fn an_interrupt_while_the_session_starts_closes_it_and_ends_with_status_7() {
    // Interrupted while the session starts (the second check), and after it is closed (the third).
    for (command, checks) in [("info", 1), ("info", 2), ("eject", 1), ("eject", 2)] {
        let sim = SimulatedInstrument::builder().gripped(Sheet::letter()).build();
        let run = run_command(
            &[command],
            SimConnect::with_instrument(sim.clone()),
            ScriptedConsole::new().interrupt_after(checks),
        );
        assert!(
            matches!(run.error(), CliError::Interrupted { instrument_opened: true }),
            "{command} {checks}: {:?}",
            run.error()
        );
        assert_eq!(run.error().status(), ExitStatus::UserAbort);
        assert!(run.error().to_string().contains("closed before stopping"), "{}", run.error());
        assert_eq!(run.connect.starts(), 1);
        assert!(run.said().is_empty(), "{command}: nothing is reported: {}", run.said());
        assert!(sim.gripped_sheet().is_none(), "the start-up eject ran");
        assert_eq!(run.commands().last().map(String::as_str), Some("IS 0"));
    }
}

#[test]
fn head_clean_moves_the_head_there_and_head_park_brings_it_back() {
    use dtp70::protocol::command::Location;
    use dtp70_cli::commands::{AT_CLEANING_POSITION, PARKED};
    let sim = SimulatedInstrument::new();
    let run = run_command(
        &["head", "clean"],
        SimConnect::with_instrument(sim.clone()),
        ScriptedConsole::new(),
    );
    run.result.as_ref().unwrap();
    assert_eq!(sim.state().location, Some(Location::OpticsCleaning));
    assert!(!sim.state().lamp_on);
    assert_eq!(run.said(), AT_CLEANING_POSITION);
    assert!(run.said().contains("dtp70 head park"));
    let commands = run.commands();
    // The start-up as `eject` sends it, then ML 04 and nothing after it (the LED is idle).
    let ep = commands.iter().position(|c| c == "EP").unwrap();
    assert_eq!(commands[ep..], ["EP", "HS 1000", "LM 1", "SR 100", "IS 0", "ML 4"]);
    for forbidden in ["GP", "MS", "CS", "AS", "MH", "LP", "MR"] {
        assert!(!commands.iter().any(|c| c.starts_with(forbidden)), "{forbidden}");
    }
    assert!(sim.violations().is_empty() && sim.breaches_of_guards().is_empty());

    let run = run_command(
        &["head", "park"],
        SimConnect::with_instrument(sim.clone()),
        ScriptedConsole::new(),
    );
    run.result.as_ref().unwrap();
    assert_eq!(sim.state().location, Some(Location::Park));
    assert_eq!(run.said(), PARKED);
    assert_eq!(run.commands().last().map(String::as_str), Some("ML 0"));
    assert!(sim.violations().is_empty() && sim.breaches_of_guards().is_empty());
}

#[test]
fn head_clean_is_refused_while_a_sheet_may_be_gripped() {
    use dtp70::protocol::command::{Location, Mnemonic};
    use dtp70::sim::{Injection, Trigger};
    // Every EP of the start-up eject fails: a sheet may still be gripped. The close ejects
    // it, so each run injects the failures again.
    let sim = SimulatedInstrument::builder().gripped(Sheet::letter()).build();
    for action in ["clean", "park"] {
        sim.inject(
            Trigger::next(Mnemonic::Ep).times(3),
            Injection::Status { status: 0x01, performed: false },
        );
        let run = run_command(
            &["head", action],
            SimConnect::with_instrument(sim.clone()),
            ScriptedConsole::new(),
        );
        assert!(
            matches!(run.error(), CliError::Head(dtp70::Error::Refused(_))),
            "{action}: {:?}",
            run.error()
        );
        assert_eq!(run.error().status(), ExitStatus::InstrumentError);
        assert!(
            run.error().to_string().contains("a sheet is or may be gripped"),
            "{}",
            run.error()
        );
        assert!(!run.commands().iter().any(|c| c.starts_with("ML")), "{action}");
        assert_ne!(sim.state().location, Some(Location::OpticsCleaning));
        assert!(run.said().is_empty());
        // The close ejected the sheet (the driver refuses the second run's move all the
        // same: it cannot know that the failed EPs found the feeder empty).
        assert!(sim.gripped_sheet().is_none(), "{action}");
    }
}

#[test]
fn head_help_says_the_move_is_not_verified() {
    let mut command = Cli::command();
    let head = command.find_subcommand_mut("head").unwrap();
    let clean = head.find_subcommand_mut("clean").unwrap().render_long_help().to_string();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    for needed in [
        "Not yet verified on the author's DTP70",
        "`ML 04`",
        "optics glass",
        "UV filter lever",
        "white calibration reference",
        "Never move the head by hand",
        "`dtp70 head park`",
        "--no-led",
    ] {
        assert!(clean.contains(needed), "{needed}: {clean}");
    }
    let park = head.find_subcommand_mut("park").unwrap().render_long_help().to_string();
    let park = park.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(park.contains("`ML 00`") && park.contains("not yet verified"), "{park}");
}

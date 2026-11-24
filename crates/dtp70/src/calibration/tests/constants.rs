//! Loading the calibration constants: the sequence, the unit's real replies, and each way
//! a constant fails softly.

use std::collections::HashMap;

use super::{UNIT_SF, start, wire};
use crate::calibration::{LoadedConstants, load_constants};
use crate::error::{CalibrationError, Constant, Error};
use crate::test_support::Script;
use crate::transport::TransportError;
use crate::units::{Band, ScaleFactors};

/// The constants part of `letter-sequence.txt` (lines 5 to 59).
fn constants_sequence() -> Vec<String> {
    let mut lines = vec!["SF".to_owned()];
    for mnemonic in ["FS", "LC", "LW"] {
        lines.extend(Band::ALL.iter().map(|band| format!("{mnemonic} {}", band.wavelength_nm())));
    }
    lines.extend(["UR 0", "UR 1", "GC", "GC 0 1280", "MT", "GG 0"].map(str::to_owned));
    lines.iter().map(|line| wire(line)).collect()
}

/// Replies to the constants queries, by command as `letter-sequence.txt` writes it.
pub(super) type Replies = HashMap<String, Vec<u8>>;

/// The replies of the unit, from the frame logs the C test reads them from
/// (`test_dtp70.c` `load_consts()`: `logs/frame-05.log` for SF, UR, MT and GG, and
/// `logs/frame-06.log` for FS, LC, LW and the GC blob). Only replies with status 00 count.
pub(super) fn unit_replies() -> Replies {
    let mut replies = Replies::new();
    for log in [
        include_str!("../../../tests/fixtures/frame-05.log"),
        include_str!("../../../tests/fixtures/frame-06.log"),
    ] {
        let mut command = String::new();
        for line in log.lines() {
            let Some((direction, rest)) = line.split_at_checked(3) else { continue };
            let bytes: Vec<u8> = rest
                .split_whitespace()
                .map_while(|hex| u8::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 2))
                .collect();
            if direction == "-> " && bytes.len() >= 8 {
                let length = u32::from_be_bytes(bytes[1..5].try_into().unwrap()) as usize;
                let mnemonic = String::from_utf8_lossy(&bytes[5..7]).into_owned();
                command = match &bytes[7..7 + length] {
                    [] => mnemonic,
                    [byte] => format!("{mnemonic} {byte}"),
                    [high, low] => format!("{mnemonic} {}", u16::from_be_bytes([*high, *low])),
                    [a, b, c, d] => format!(
                        "{mnemonic} {} {}",
                        u16::from_be_bytes([*a, *b]),
                        u16::from_be_bytes([*c, *d])
                    ),
                    _ => String::new(),
                };
            } else if direction == "<- " && bytes.len() >= 6 && bytes[0] == 0x02 && bytes[5] == 0 {
                let size = u32::from_be_bytes(bytes[1..5].try_into().unwrap()) as usize;
                if bytes.len() >= 6 + size && !command.is_empty() {
                    replies.insert(command.clone(), bytes[6..6 + size].to_vec());
                }
            }
        }
    }
    // The probe of frame-05.log sent MT with a parameter byte (MT 0, MT 1); the driver
    // sends it bare. The reply is the same.
    if let Some(temperature) = replies.get("MT 0").cloned() {
        replies.insert("MT".to_owned(), temperature);
    }
    replies
}

/// Queues the replies to `lines`; a command with no reply in the map gets status 0x04.
fn queue(script: &Script, replies: &Replies, lines: &[String]) {
    for line in lines {
        match replies.get(line) {
            Some(payload) => script.ok(payload),
            None => script.status(0x04),
        }
    }
}

/// The commands the loader sends (as `letter-sequence.txt` writes them) when the unit
/// answers `replies`: a per-channel constant stops at its first failure, and the blob is
/// read only if its size was read and can hold the matrix.
fn sent_lines(replies: &Replies) -> Vec<String> {
    let mut lines = vec!["SF".to_owned()];
    for mnemonic in ["FS", "LC", "LW"] {
        for band in Band::ALL {
            let line = format!("{mnemonic} {}", band.wavelength_nm());
            let answered = replies.contains_key(&line);
            lines.push(line);
            if !answered {
                break;
            }
        }
    }
    lines.extend(["UR 0", "UR 1", "GC"].map(str::to_owned));
    if let Some(&[high, low]) = replies.get("GC").map(Vec::as_slice) {
        let size = u16::from_be_bytes([high, low]);
        if size >= 0x400 {
            lines.push(format!("GC 0 {size}"));
        }
    }
    lines.extend(["MT", "GG 0"].map(str::to_owned));
    lines
}

/// Loads with the unit answering `replies`, and checks that what was sent is what
/// [`sent_lines`] says.
fn load_with(replies: &Replies) -> (Script, Result<LoadedConstants, Error>) {
    let (script, mut instrument) = start();
    let lines = sent_lines(replies);
    queue(&script, replies, &lines);
    let loaded = load_constants(&mut instrument);
    assert_eq!(script.sent(), lines.iter().map(|line| wire(line)).collect::<Vec<_>>());
    assert_eq!(script.unread(), 0);
    (script, loaded)
}

#[test]
fn the_unit_s_replies_load_in_the_letter_sequence() {
    // letter-sequence.txt lines 5 to 59, with the unit's replies of frame-05/06.log.
    let replies = unit_replies();
    let (script, mut instrument) = start();
    queue(&script, &replies, &sent_lines(&replies));
    let loaded = load_constants(&mut instrument).unwrap();
    assert_eq!(script.sent(), constants_sequence());
    assert_eq!(script.unread(), 0);

    // data-formats.md section 5: SF 8198 and 3459; FS 0190 = 399.50 nm; LW 0190 =
    // 0.78446480; UR 0.3616 and 0.2220; MT 0x01d9 = 29.56 C; GG 4562.
    let scale = loaded.scale.clone().unwrap();
    assert_eq!(scale, ScaleFactors::from_raw(UNIT_SF.0, UNIT_SF.1).unwrap());
    assert_eq!(instrument.mechanism().scale(), scale);
    let wavelengths = loaded.wavelengths.clone().unwrap();
    assert_eq!(wavelengths.nanometres(Band::ALL[0]), 399.5);
    let plaque = loaded.plaque.clone().unwrap();
    assert!((plaque.fraction(Band::ALL[0]) - 0.784_464_8).abs() < 1e-12);
    // The diagonal of the unit's matrix is 0.975 to 1.04 (spectral::constants).
    let cross_talk = loaded.cross_talk.clone().unwrap();
    for band in Band::ALL {
        let diagonal = cross_talk.coefficient(band, band);
        assert!((0.97..=1.05).contains(&diagonal), "{band}: {diagonal}");
    }
    let uv = loaded.uv_references.unwrap();
    assert!((uv.zero - 0.361_606_9).abs() < 1e-12 && (uv.one - 0.221_972_4).abs() < 1e-12);
    assert!((loaded.lamp_temperature.unwrap().get() - 29.5625).abs() < 1e-12);
    assert_eq!(loaded.lamp_usage, Some(4_562));
    // test_dtp70.c test_real prints the factory LC[8] as 0.9938.
    let lamp_compensation = loaded.lamp_compensation.unwrap();
    assert!((lamp_compensation[Band::WHITE_BASELINE] - 0.9938).abs() < 5e-5);
    let usable = loaded.usable().unwrap();
    assert_eq!(usable.scale(), scale);
    assert_eq!(usable.spectral().plaque(), &plaque);
}

#[test]
fn a_failed_channel_query_stops_that_constant_and_the_loading_goes_on() {
    // measurement.md section 2: a failed query leaves its item unloaded and start-up
    // carries on; the per-channel queries stop at the first failure.
    let mut replies = unit_replies();
    replies.remove("FS 440");
    let (script, loaded) = load_with(&replies);
    let loaded = loaded.unwrap();
    // FS 460 to FS 700 are not sent; LC 400 follows FS 440.
    let mut expected = constants_sequence();
    expected.drain(4..17);
    assert_eq!(script.sent(), expected);
    assert_eq!(
        loaded.wavelengths,
        Err(CalibrationError::ConstantNotRead { constant: Constant::ChannelWavelengths })
    );
    assert!(loaded.plaque.is_ok() && loaded.cross_talk.is_ok() && loaded.scale.is_ok());
    assert_eq!(
        loaded.usable(),
        Err(CalibrationError::ConstantNotRead { constant: Constant::ChannelWavelengths })
    );
}

#[test]
fn implausible_constants_are_not_loaded() {
    // test_core.c: "An implausible LW or FS is not loaded, so the hold is refused" (LW all
    // 0, FS not increasing).
    let mut replies = unit_replies();
    for band in Band::ALL {
        replies.insert(format!("LW {}", band.wavelength_nm()), vec![0; 4]);
    }
    let (_, loaded) = load_with(&replies);
    let loaded = loaded.unwrap();
    assert!(matches!(
        loaded.plaque,
        Err(CalibrationError::ImplausiblePlaqueReflectance { band, .. }) if band == Band::ALL[0]
    ));
    assert!(matches!(loaded.usable(), Err(CalibrationError::ImplausiblePlaqueReflectance { .. })));

    let mut replies = unit_replies();
    let fs_500 = replies["FS 500"].clone();
    let fs_520 = replies["FS 520"].clone();
    replies.insert("FS 500".to_owned(), fs_520);
    replies.insert("FS 520".to_owned(), fs_500);
    let (_, loaded) = load_with(&replies);
    assert!(matches!(
        loaded.unwrap().wavelengths,
        Err(CalibrationError::ImplausibleWavelength { .. })
    ));

    // A diagonal entry outside 0.5 to 1.5 (the first entry of the matrix, at 0x100).
    let mut replies = unit_replies();
    let blob = replies.get_mut("GC 0 1280").unwrap();
    blob[0x100..0x104].copy_from_slice(&0_i32.to_be_bytes());
    let (_, loaded) = load_with(&replies);
    assert!(matches!(
        loaded.unwrap().cross_talk,
        Err(CalibrationError::ImplausibleCrossTalk { band, value })
            if band == Band::ALL[0] && value == 0.0
    ));
}

#[test]
fn scale_factors_outside_half_to_twice_nominal_are_not_loaded() {
    // test_dtp70.c: SF 0/3459, 8198/1, 65535/3459, 8198/7000 not loaded (and the hold
    // refused with nothing sent); 15576/3459 and 8198/1800 loaded.
    for (x, y, loaded) in [
        (0_u16, 3_459_u16, false),
        (8_198, 1, false),
        (65_535, 3_459, false),
        (8_198, 7_000, false),
        (15_576, 3_459, true),
        (8_198, 1_800, true),
    ] {
        let mut replies = unit_replies();
        replies.insert("SF".to_owned(), [x.to_be_bytes(), y.to_be_bytes()].concat());
        let (script, mut instrument) = start();
        queue(&script, &replies, &sent_lines(&replies));
        let constants = load_constants(&mut instrument).unwrap();
        assert_eq!(constants.scale.is_ok(), loaded, "SF {x} {y}");
        if loaded {
            assert_eq!(instrument.mechanism().scale(), constants.scale.clone().unwrap());
        } else {
            assert!(matches!(constants.scale, Err(CalibrationError::ImplausibleScale(_))));
            assert!(matches!(constants.usable(), Err(CalibrationError::ImplausibleScale(_))));
            assert_eq!(instrument.mechanism().scale(), ScaleFactors::NOMINAL);
        }
    }
}

#[test]
fn a_blob_too_small_for_the_matrix_is_not_read() {
    let mut replies = unit_replies();
    replies.insert("GC".to_owned(), 0x03FF_u16.to_be_bytes().to_vec());
    let (script, loaded) = load_with(&replies);
    let mut expected = constants_sequence();
    expected.retain(|line| *line != wire("GC 0 1280"));
    assert_eq!(script.sent(), expected);
    assert_eq!(loaded.unwrap().cross_talk, Err(CalibrationError::BlobTooSmall { size: 0x3FF }));
    // A blob reply of the wrong length is a soft failure.
    let mut replies = unit_replies();
    replies.get_mut("GC 0 1280").unwrap().pop();
    let (script, loaded) = load_with(&replies);
    assert_eq!(
        loaded.unwrap().cross_talk,
        Err(CalibrationError::ConstantNotRead { constant: Constant::CrossTalk })
    );
    assert_eq!(script.sent(), constants_sequence());
    // So is a failed size query: the blob is not read.
    let mut replies = unit_replies();
    replies.remove("GC");
    let (_, loaded) = load_with(&replies);
    assert_eq!(
        loaded.unwrap().cross_talk,
        Err(CalibrationError::ConstantNotRead { constant: Constant::CrossTalk })
    );
}

#[test]
fn optional_values_that_fail_are_left_out() {
    // LC, UR, MT and GG 00 are only reported: their failures cost nothing a read needs.
    let mut replies = unit_replies();
    for key in ["LC 600", "UR 1", "MT", "GG 0"] {
        replies.remove(key);
    }
    let (_, loaded) = load_with(&replies);
    let loaded = loaded.unwrap();
    assert_eq!(
        (
            loaded.lamp_compensation,
            loaded.uv_references,
            loaded.lamp_temperature,
            loaded.lamp_usage
        ),
        (None, None, None, None)
    );
    assert!(loaded.usable().is_ok());
}

#[test]
fn a_dead_session_ends_the_loading() {
    // The loader's only error is the one that killed the session; nothing more is sent.
    let replies = unit_replies();
    let (script, mut instrument) = start();
    let lines = sent_lines(&replies);
    queue(&script, &replies, &lines[..20]);
    script.fail_read(TransportError::Timeout);
    let error = load_constants(&mut instrument).unwrap_err();
    assert!(error.is_session_dead());
    assert_eq!(script.sent(), constants_sequence()[..21]);
}

#[test]
fn the_sheet_hold_order_of_missing_constants() {
    // A sheet hold checks SF and LW first, then FS and the matrix (dtp70_core_hold_sheet).
    let mut replies = unit_replies();
    replies.remove("SF");
    replies.remove("LW 400");
    replies.remove("FS 400");
    let (_, loaded) = load_with(&replies);
    let loaded = loaded.unwrap();
    assert_eq!(
        loaded.usable(),
        Err(CalibrationError::ConstantNotRead { constant: Constant::ScaleFactors })
    );
    let loaded = LoadedConstants { scale: Ok(ScaleFactors::NOMINAL), ..loaded };
    assert_eq!(
        loaded.usable(),
        Err(CalibrationError::ConstantNotRead { constant: Constant::PlaqueReflectance })
    );
    let loaded = LoadedConstants { plaque: unit_loaded().plaque, ..loaded };
    assert_eq!(
        loaded.usable(),
        Err(CalibrationError::ConstantNotRead { constant: Constant::ChannelWavelengths })
    );
}

/// The constants loaded from the unit's replies.
pub(super) fn unit_loaded() -> LoadedConstants {
    let (_, loaded) = load_with(&unit_replies());
    loaded.unwrap()
}

#[test]
fn the_loader_fits_the_identify_seam() {
    // session::identify runs the loader after VI 01, VI 00 and SN 00 (letter-sequence.txt
    // lines 1 to 59).
    let replies = unit_replies();
    let (script, mut instrument) = start();
    script.ok(b"DTP70\0");
    let model = crate::session::start_session(&mut instrument).unwrap();
    script.ok(b"X-Rite DTP70 Firmware Version: G718");
    script.ok(b"X-Rite DTP70 Boot Version: B101\0");
    script.ok(b"002367\0");
    queue(&script, &replies, &sent_lines(&replies));
    let (identity, loaded) = crate::session::identify(
        &mut instrument,
        &crate::options::Options::default(),
        &model,
        load_constants,
    )
    .unwrap();
    assert_eq!(identity.serial_number.as_deref(), Some("002367"));
    assert!(loaded.usable().is_ok());
    let mut expected: Vec<String> = ["MN", "VI 1", "VI 0", "SN 0"].map(wire).to_vec();
    expected.extend(constants_sequence());
    assert_eq!(script.sent(), expected);
}

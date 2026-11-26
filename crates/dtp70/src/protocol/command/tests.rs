use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::protocol::frame::encode;
use crate::units::{XTicks, YTicks};

/// The allow list, written out: mnemonic, payload bytes, stream, and the parameter
/// values allowed (for one-byte and two-byte parameters), or `None` where a guard, not a
/// range, decides.
fn allow_list() -> BTreeMap<(String, usize, bool), Option<BTreeSet<u32>>> {
    let range = |values: std::ops::RangeInclusive<u32>| Some(values.collect::<BTreeSet<_>>());
    let bands = Some((400..=700).step_by(20).collect::<BTreeSet<u32>>());
    let mut table = BTreeMap::new();
    for mnemonic in ["MN", "SF", "GC", "MT", "XY", "AF", "SS", "HS", "SR", "LM", "GP", "EP", "MR"] {
        table.insert((mnemonic.to_owned(), 0, false), None);
    }
    table.insert(("VI".to_owned(), 1, false), range(0..=2));
    table.insert(("SN".to_owned(), 1, false), range(0..=3));
    for mnemonic in ["FS", "LC", "LW"] {
        table.insert((mnemonic.to_owned(), 2, false), bands.clone());
    }
    table.insert(("UR".to_owned(), 1, false), range(0..=1));
    table.insert(("GG".to_owned(), 1, false), range(0..=0));
    table.insert(("GC".to_owned(), 4, false), None);
    table.insert(("IS".to_owned(), 1, false), range(0..=2));
    table.insert(("HS".to_owned(), 2, false), range(50..=1000));
    table.insert(("SR".to_owned(), 2, false), range(100..=100));
    table.insert(("LM".to_owned(), 1, false), range(0..=1));
    table.insert(("LP".to_owned(), 1, false), range(0..=0));
    // ML 04 is the optics cleaning position.
    table.insert(("ML".to_owned(), 1, false), range(0..=4));
    table.insert(("MH".to_owned(), 8, false), None);
    table.insert(("CS".to_owned(), 2, true), range(1..=500));
    table.insert(("MS".to_owned(), 8, true), None);
    table.insert(("AS".to_owned(), 6, true), None);
    table
}

/// Moves and row scans whose payload layout is checked: both signs, both axes, the
/// magnitude limit.
const MOVES: [(i32, i32); 6] =
    [(1, -1), (-1, 1), (600, 0), (-600, 12), (100_000, -100_000), (-100_000, 100_000)];

/// One command of each form: the allow-list test expands each into every value of its
/// form ([`every_value_of_form`]) and checks that every form has a witness.
fn command_witnesses() -> Vec<Command> {
    vec![
        ReadModelName.into(),
        ReadVersion(VersionId::Boot).into(),
        ReadSerialNumber(SerialSlot::Instrument).into(),
        ReadScaleFactors.into(),
        ReadChannelWavelength(Band::ALL[0]).into(),
        ReadLampCompensation(Band::ALL[0]).into(),
        ReadPlaqueReflectance(Band::ALL[0]).into(),
        ReadUvRatio(UvRatioIndex::Zero).into(),
        ReadBlobSize.into(),
        ReadBlob { offset: 0, length: 0x500 }.into(),
        ReadLampTemperature.into(),
        ReadLampUsage.into(),
        SetLed(LedState::Idle).into(),
        ReadHeadPosition.into(),
        ReadHeadSpeed.into(),
        ReadSampleRate.into(),
        ReadLampMode.into(),
        ReadAlignmentDivisor.into(),
        ReadWhiteBaseline.into(),
        SetHeadSpeed(HeadSpeed::BASE).into(),
        SetSampleRate(SampleRate::PerSecond100).into(),
        SetLampMode(LampMode::On).into(),
        SwitchLampOff.into(),
        GripSheet.into(),
        EjectSheet.into(),
        Reset.into(),
        MoveToLocation(Location::Park).into(),
        MoveHead(HeadMove::new(TickOffset::new(XTicks::new(1), YTicks::new(-1))).unwrap()).into(),
    ]
}

/// Every value of the form `witness` is of that its types accept (every raw value of a
/// ranged parameter is tried). The match is exhaustive, so a new form does not compile
/// until it is expanded here.
fn every_value_of_form(witness: Command) -> Vec<Command> {
    match witness {
        Command::ReadModelName(_) => vec![ReadModelName.into()],
        Command::ReadVersion(_) => [VersionId::Boot, VersionId::Firmware, VersionId::Application]
            .map(|id| ReadVersion(id).into())
            .to_vec(),
        Command::ReadSerialNumber(_) => [
            SerialSlot::Instrument,
            SerialSlot::DigitalBoard,
            SerialSlot::Optics,
            SerialSlot::Plaque,
        ]
        .map(|slot| ReadSerialNumber(slot).into())
        .to_vec(),
        Command::ReadScaleFactors(_) => vec![ReadScaleFactors.into()],
        Command::ReadChannelWavelength(_) => {
            every_band().map(|band| ReadChannelWavelength(band).into()).collect()
        }
        Command::ReadLampCompensation(_) => {
            every_band().map(|band| ReadLampCompensation(band).into()).collect()
        }
        Command::ReadPlaqueReflectance(_) => {
            every_band().map(|band| ReadPlaqueReflectance(band).into()).collect()
        }
        Command::ReadUvRatio(_) => {
            [UvRatioIndex::Zero, UvRatioIndex::One].map(|index| ReadUvRatio(index).into()).to_vec()
        }
        Command::ReadBlobSize(_) => vec![ReadBlobSize.into()],
        Command::ReadBlob(_) => vec![ReadBlob { offset: 0, length: 0x500 }.into()],
        Command::ReadLampTemperature(_) => vec![ReadLampTemperature.into()],
        Command::ReadLampUsage(_) => vec![ReadLampUsage.into()],
        Command::SetLed(_) => [LedState::Idle, LedState::Ready, LedState::Error]
            .map(|state| SetLed(state).into())
            .to_vec(),
        Command::ReadHeadPosition(_) => vec![ReadHeadPosition.into()],
        Command::ReadHeadSpeed(_) => vec![ReadHeadSpeed.into()],
        Command::ReadSampleRate(_) => vec![ReadSampleRate.into()],
        Command::ReadLampMode(_) => vec![ReadLampMode.into()],
        Command::ReadAlignmentDivisor(_) => vec![ReadAlignmentDivisor.into()],
        Command::ReadWhiteBaseline(_) => vec![ReadWhiteBaseline.into()],
        Command::SetHeadSpeed(_) => (0..=u16::MAX)
            .filter_map(|speed| HeadSpeed::new(speed).ok())
            .map(|speed| SetHeadSpeed(speed).into())
            .collect(),
        Command::SetSampleRate(_) => vec![SetSampleRate(SampleRate::PerSecond100).into()],
        Command::SetLampMode(_) => {
            [LampMode::Off, LampMode::On].map(|mode| SetLampMode(mode).into()).to_vec()
        }
        Command::SwitchLampOff(_) => vec![SwitchLampOff.into()],
        Command::GripSheet(_) => vec![GripSheet.into()],
        Command::EjectSheet(_) => vec![EjectSheet.into()],
        Command::Reset(_) => vec![Reset.into()],
        Command::MoveToLocation(_) => [
            Location::Park,
            Location::Plaque,
            Location::DarkReference,
            Location::Backer,
            Location::OpticsCleaning,
        ]
        .map(|location| MoveToLocation(location).into())
        .to_vec(),
        Command::MoveHead(_) => MOVES
            .map(|(dx, dy)| {
                MoveHead(HeadMove::new(TickOffset::new(XTicks::new(dx), YTicks::new(dy))).unwrap())
                    .into()
            })
            .to_vec(),
    }
}

/// Every value of the stream form `witness` is of that its types accept. Exhaustive,
/// like [`every_value_of_form`].
fn every_value_of_stream_form(witness: StreamCommand) -> Vec<StreamCommand> {
    match witness {
        StreamCommand::Stationary(_) => (0..=u16::MAX)
            .filter_map(|count| ReadingCount::new(count).ok())
            .map(StreamCommand::Stationary)
            .collect(),
        StreamCommand::Moving(_) => MOVES
            .map(|(dx, dy)| {
                let scan = RowScan::new(
                    TickOffset::new(XTicks::new(dx), YTicks::new(dy)),
                    HeadSpeed::BASE,
                )
                .unwrap();
                StreamCommand::Moving(scan)
            })
            .to_vec(),
        StreamCommand::Alignment(_) => ScanDirection::ALL
            .into_iter()
            .flat_map(|direction| {
                (0..=u16::MAX).filter_map(move |steps| AlignmentScan::new(direction, steps).ok())
            })
            .map(StreamCommand::Alignment)
            .collect(),
    }
}

fn every_band() -> impl Iterator<Item = Band> {
    (0..=u16::MAX).filter_map(|wavelength| Band::from_wavelength_nm(wavelength).ok())
}

/// Every form the crate can encode, with every value of each ranged parameter that
/// its type accepts.
fn every_encodable_request() -> Vec<Request> {
    let witnesses = command_witnesses();
    let names: BTreeSet<&str> = witnesses.iter().map(Command::form_name).collect();
    let all: BTreeSet<&str> = Command::FORM_NAMES.iter().copied().collect();
    assert_eq!(names, all, "a command form has no witness");
    assert_eq!(witnesses.len(), all.len(), "a command form has two witnesses");
    let stream_witnesses = [
        StreamCommand::Stationary(ReadingCount::new(1).unwrap()),
        StreamCommand::Moving(
            RowScan::new(TickOffset::new(XTicks::new(600), YTicks::ZERO), HeadSpeed::BASE).unwrap(),
        ),
        StreamCommand::Alignment(AlignmentScan::new(ScanDirection::Right, 1).unwrap()),
    ];
    let mut requests: Vec<Request> =
        witnesses.into_iter().flat_map(every_value_of_form).map(Request::from).collect();
    requests.extend(
        stream_witnesses.into_iter().flat_map(every_value_of_stream_form).map(Request::from),
    );
    requests
}

#[test]
fn the_fixed_fields_and_layouts_of_the_move_and_scan_payloads() {
    // MH and MS carry dx then dy as signed 32-bit big endian; AS carries 540 nm (u16), the
    // steps (u16), the direction byte and step code 0, and nothing else.
    for request in every_encodable_request() {
        let payload = request.payload().to_vec();
        match request {
            Request::Command(Command::MoveHead(MoveHead(head_move))) => {
                let expected = [
                    head_move.offset().x.get().to_be_bytes(),
                    head_move.offset().y.get().to_be_bytes(),
                ]
                .concat();
                assert_eq!(payload, expected, "{request}");
            }
            Request::Stream(StreamCommand::Moving(scan)) => {
                let expected =
                    [scan.dx().get().to_be_bytes(), scan.dy().get().to_be_bytes()].concat();
                assert_eq!(payload, expected, "{request}");
            }
            Request::Stream(StreamCommand::Alignment(scan)) => {
                let [steps_high, steps_low] = scan.steps().to_be_bytes();
                assert_eq!(
                    payload,
                    [0x02, 0x1C, steps_high, steps_low, scan.direction().byte(), 0],
                    "{request}"
                );
            }
            _ => {}
        }
    }
    // The layout with the sign bits spelled out.
    let back = HeadMove::new(TickOffset::new(XTicks::new(-2), YTicks::new(189))).unwrap();
    assert_eq!(
        Command::from(MoveHead(back)).payload().as_slice(),
        [0xFF, 0xFF, 0xFF, 0xFE, 0, 0, 0, 0xBD]
    );
}

#[test]
fn every_encodable_command_is_on_the_allow_list() {
    let expected = allow_list();
    let mut seen: BTreeMap<(String, usize, bool), BTreeSet<u32>> = BTreeMap::new();
    for request in every_encodable_request() {
        let frame = encode(&request);
        let reply_id = frame[0];
        let size = usize::try_from(u32::from_be_bytes(frame[1..5].try_into().unwrap())).unwrap();
        let mnemonic = String::from_utf8(frame[5..7].to_vec()).unwrap();
        let payload = &frame[7..frame.len() - 1];
        assert_eq!(payload.len(), size, "{request}");
        assert_eq!(frame.last(), Some(&0x0D), "{request}");
        assert_eq!(reply_id == 0x06, request.is_stream(), "{request}");
        assert_eq!(reply_id == 0x02, !request.is_stream(), "{request}");
        assert_eq!(mnemonic, request.mnemonic().to_string());
        let value = match *payload {
            [byte] => u32::from(byte),
            [high, low] => u32::from(u16::from_be_bytes([high, low])),
            _ => 0,
        };
        seen.entry((mnemonic, size, request.is_stream())).or_default().insert(value);
    }
    let expected_keys: BTreeSet<_> = expected.keys().cloned().collect();
    let seen_keys: BTreeSet<_> = seen.keys().cloned().collect();
    assert_eq!(seen_keys, expected_keys, "forms the crate can encode != the allow list");
    for (key, allowed) in expected {
        if let Some(allowed) = allowed {
            assert_eq!(seen[&key], allowed, "values of {key:?}");
        }
    }
}

#[test]
fn forms_never_sent_cannot_be_built() {
    // MH 0 0 and an MS with dx 0 were never sent to the instrument.
    assert_eq!(
        HeadMove::new(TickOffset::new(XTicks::ZERO, YTicks::ZERO)),
        Err(FormError::NullMove)
    );
    assert_eq!(
        RowScan::new(TickOffset::new(XTicks::ZERO, YTicks::new(5)), HeadSpeed::BASE),
        Err(FormError::ScanWithoutX)
    );
    assert_eq!(
        RowScan::new(TickOffset::new(XTicks::ZERO, YTicks::ZERO), HeadSpeed::BASE),
        Err(FormError::ScanWithoutX)
    );
    // The magnitude rule comes first, and is a position guard's refusal.
    let too_far = HeadMove::new(TickOffset::new(XTicks::ZERO, YTicks::new(-100_001))).unwrap_err();
    assert!(matches!(too_far, FormError::MoveTooLarge { .. }));
    assert!(too_far.is_position_guard());
    assert!(!FormError::NullMove.is_position_guard());
    assert!(HeadMove::new(TickOffset::new(XTicks::new(100_000), YTicks::new(-100_000))).is_ok());
    assert!(
        RowScan::new(TickOffset::new(XTicks::new(i32::MIN), YTicks::ZERO), HeadSpeed::BASE)
            .is_err()
    );
    // AS: 240 steps across, 400 along.
    assert!(AlignmentScan::new(ScanDirection::Right, 240).is_ok());
    assert!(AlignmentScan::new(ScanDirection::Left, 241).is_err());
    assert!(AlignmentScan::new(ScanDirection::Backward, 400).is_ok());
    assert!(AlignmentScan::new(ScanDirection::Forward, 401).is_err());
    assert!(AlignmentScan::new(ScanDirection::Forward, 0).is_err());
    assert!(ReadingCount::new(0).is_err() && ReadingCount::new(501).is_err());
}

#[test]
fn the_fixed_locations() {
    let all = [
        Location::Park,
        Location::Plaque,
        Location::DarkReference,
        Location::Backer,
        Location::OpticsCleaning,
    ];
    assert_eq!(all.map(Location::byte), [0, 1, 2, 3, 4]);
    // The cleaning position's X on the unit is not known.
    assert_eq!(
        all.map(|location| location.nominal_x().map(XTicks::get)),
        [Some(0), Some(32), Some(-2), Some(86), None]
    );
    assert_eq!(Location::Plaque.nominal_x(), Some(PLAQUE_NOMINAL_X));
    let ml04 = Request::Command(MoveToLocation(Location::OpticsCleaning).into());
    assert_eq!(ml04.to_string(), "ML 04");
    assert_eq!(Location::OpticsCleaning.to_string(), "the optics cleaning position (ML 04)");
}

#[test]
fn timeouts() {
    let command = |command: Command| command.reply_timeout();
    assert_eq!(command(ReadModelName.into()), Duration::from_secs(12));
    assert_eq!(command(SetLed(LedState::Ready).into()), Duration::from_secs(12));
    assert_eq!(command(SwitchLampOff.into()), Duration::from_secs(12));
    for mechanical in [
        GripSheet.into(),
        EjectSheet.into(),
        Reset.into(),
        MoveToLocation(Location::Plaque).into(),
        MoveToLocation(Location::OpticsCleaning).into(),
    ] {
        assert_eq!(command(mechanical), Duration::from_secs(60));
    }
    let stream = |stream: StreamCommand| stream.timeout();
    // 12 s + 0.05 s x n
    assert_eq!(
        stream(StreamCommand::Stationary(ReadingCount::new(25).unwrap())),
        Duration::from_millis(13_250)
    );
    // 15 s + 0.1 s x n
    let scan = AlignmentScan::new(ScanDirection::Forward, 189).unwrap();
    assert_eq!(stream(StreamCommand::Alignment(scan)), Duration::from_secs_f64(15.0 + 0.1 * 189.0));
    // 10 s + 2 x |dx| / speed
    let row = RowScan::new(
        TickOffset::new(XTicks::new(-600), YTicks::new(3)),
        HeadSpeed::new(200).unwrap(),
    )
    .unwrap();
    assert_eq!(stream(StreamCommand::Moving(row)), Duration::from_secs(16));
    // A speed the instrument reported outside 50..=1000 times the scan as it is; a
    // reported 0 times it as the slowest speed, 50 ticks/s.
    let reported = |speed| {
        let row =
            RowScan::with_reported_speed(TickOffset::new(XTicks::new(600), YTicks::ZERO), speed)
                .unwrap();
        stream(StreamCommand::Moving(row))
    };
    assert_eq!(reported(1200), Duration::from_secs(11));
    assert_eq!(reported(20), Duration::from_secs(70));
    assert_eq!(reported(0), Duration::from_secs(34));
}

#[test]
fn replies_decode_with_exact_lengths() {
    assert_eq!(
        ReadHeadPosition.decode_reply(&[0, 0, 0x01, 0x12]).unwrap(),
        Position { x: XTicks::ZERO, y: YTicks::new(274) }
    );
    assert_eq!(ReadHeadPosition.decode_reply(&[0xFF, 0xFE, 0, 0]).unwrap().x, XTicks::new(-2));
    assert_eq!(
        ReadHeadPosition.decode_reply(&[0, 0]),
        Err(ReplyError::Length { expected: 4, actual: 2 })
    );
    assert_eq!(
        ReadHeadPosition.decode_reply(&[0; 5]),
        Err(ReplyError::TooLong { limit: 4, actual: 5 })
    );
    // SF 0x2006 0x0D83 and MT 0x01D9 on the unit.
    assert_eq!(
        ReadScaleFactors.decode_reply(&[0x20, 0x06, 0x0D, 0x83]).unwrap(),
        RawScale { x: 0x2006, y: 0x0D83 }
    );
    assert!(
        (ReadLampTemperature.decode_reply(&[0x01, 0xD9]).unwrap().get() - 29.5625).abs() < 1e-12
    );
    assert_eq!(
        ReadPlaqueReflectance(Band::ALL[0]).decode_reply(&[0xFF, 0xFF, 0xFF, 0xFE]).unwrap(),
        -2
    );
    assert_eq!(ReadLampMode.decode_reply(&[1]).unwrap(), 1);
    assert_eq!(ReadBlob { offset: 0, length: 3 }.decode_reply(&[1, 2, 3]).unwrap(), [1, 2, 3]);
    assert!(ReadBlob { offset: 0, length: 3 }.decode_reply(&[1, 2]).is_err());
    assert!(ReadBlob { offset: 0, length: 3 }.decode_reply(&[1, 2, 3, 4]).is_err());
    // Actions take any reply up to 64 bytes.
    assert_eq!(GripSheet.decode_reply(&[]), Ok(()));
    assert_eq!(GripSheet.decode_reply(&[0; 64]), Ok(()));
    assert!(GripSheet.decode_reply(&[0; 65]).is_err());
    // Text: MN up to 63 bytes, VI and SN up to 128.
    let model = ReadModelName.decode_reply(b"DTP70\0").unwrap();
    assert!(model.starts_with(b"DTP70"));
    assert_eq!(model.to_display_string(), "DTP70");
    assert!(ReadModelName.decode_reply(&[b'A'; 64]).is_err());
    let version =
        ReadVersion(VersionId::Firmware).decode_reply(b"X-Rite DTP70\x01 G718  ").unwrap();
    assert_eq!(version.to_display_string(), "X-Rite DTP70. G718");
    assert!(ReadSerialNumber(SerialSlot::Instrument).decode_reply(&[b'0'; 129]).is_err());
}

#[test]
fn records_split_into_whole_records_only() {
    let data = vec![7_u8; 3 * MEASUREMENT_RECORD_BYTES];
    assert_eq!(split_records::<MEASUREMENT_RECORD_BYTES>(&data).unwrap().len(), 3);
    assert_eq!(split_records::<MEASUREMENT_RECORD_BYTES>(&data[..119]), Err(119));
    assert_eq!(split_records::<ALIGNMENT_RECORD_BYTES>(&[]).unwrap().len(), 0);
    let scan = AlignmentScan::new(ScanDirection::Left, 10).unwrap();
    assert_eq!(scan.travel(), TickOffset::new(XTicks::new(-10), YTicks::ZERO));
    assert_eq!(ScanDirection::Backward.travel(5), TickOffset::new(XTicks::ZERO, YTicks::new(-5)));
}

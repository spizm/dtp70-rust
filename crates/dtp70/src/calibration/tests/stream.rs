//! Streams through the lamp clock, and the lamp cool-down. The cool-down has never run on
//! the instrument: these scripted cases are all the evidence for it.

use std::time::Duration;

use super::{COOL_HEADER, header, page, queue_position, queue_stream, reading, wire_all};
use crate::calibration::stream::COOLDOWN_MAX_WAIT;
use crate::error::{AbortSource, CalibrationError, Error, MeasurementError};
use crate::mechanism::SheetAtStart;
use crate::options::Options;
use crate::protocol::command::{LampMode, ReadingCount};
use crate::test_support::{Script, ScriptedOperator, start};

/// 50.5 C in sixteenths: a header over the 50 C limit.
const HOT_HEADER: u16 = 808;

fn count(readings: u16) -> ReadingCount {
    ReadingCount::new(readings).unwrap()
}

fn stream(script: &Script, temperature: u16, timers: &[u16]) {
    let mut records = vec![header(temperature)];
    records.extend(timers.iter().map(|&timer| reading([100; 16], 53_400, timer, 32, 274)));
    queue_stream(script, &records);
}

fn temperature(script: &Script, sixteenths: u16) {
    script.ok(&sixteenths.to_be_bytes());
}

#[test]
fn readings_are_stamped_across_streams_and_epochs() {
    // One timer across the streams of a page; a new epoch after an LM change; a drop that
    // is not a wrap is an unexpected restart.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    let mut operator = ScriptedOperator::default();
    stream(&script, COOL_HEADER, &[500, 502]);
    let first = page.scan_stationary(&mut instrument, &mut operator, count(2)).unwrap();
    let times: Vec<f64> = first.samples.iter().map(|s| s.lamp_time.units()).collect();
    assert_eq!(times, [500.0, 502.0]);
    assert_eq!(first.header.lamp_temperature.get(), 30.0625);
    // LM 00 changes the lamp mode: the next stream starts an epoch at its raw value.
    script.ok(&[]);
    instrument.set_lamp_mode(LampMode::Off).unwrap();
    stream(&script, COOL_HEADER, &[40]);
    let second = page.scan_stationary(&mut instrument, &mut operator, count(1)).unwrap();
    assert_eq!(second.samples[0].lamp_time.units(), 40.0);
    assert_eq!(page.unexpected_restarts(), 0);
    // A drop the driver did not cause.
    stream(&script, COOL_HEADER, &[30]);
    page.scan_stationary(&mut instrument, &mut operator, count(1)).unwrap();
    assert_eq!(page.unexpected_restarts(), 1);
    // A record count other than n + 1 is only logged.
    stream(&script, COOL_HEADER, &[32, 34, 36]);
    assert_eq!(
        page.scan_stationary(&mut instrument, &mut operator, count(1)).unwrap().samples.len(),
        3
    );
    assert_eq!(script.sent(), wire_all(&["CS 2", "LM 0", "CS 1", "CS 1", "CS 1"]));
}

#[test]
fn a_page_start_begins_an_epoch_and_clears_the_restarts() {
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut operator = ScriptedOperator::default();
    let mut first_page = page(&mut instrument, &Options::default());
    stream(&script, COOL_HEADER, &[900, 100]);
    first_page.scan_stationary(&mut instrument, &mut operator, count(2)).unwrap();
    assert_eq!(first_page.unexpected_restarts(), 1);
    let mut second_page = page(&mut instrument, &Options::default());
    assert_eq!(second_page.unexpected_restarts(), 0);
    stream(&script, COOL_HEADER, &[50]);
    let samples = second_page.scan_stationary(&mut instrument, &mut operator, count(1)).unwrap();
    assert_eq!(samples.samples[0].lamp_time.units(), 50.0);
    assert_eq!(second_page.unexpected_restarts(), 0);
}

#[test]
fn a_stream_without_a_reading_is_an_error() {
    // A header alone cannot be used.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    queue_stream(&script, &[header(COOL_HEADER)]);
    assert_eq!(
        page.scan_stationary(&mut instrument, &mut ScriptedOperator::default(), count(1))
            .unwrap_err(),
        Error::Measurement(MeasurementError::StreamTooShort { records: 1 })
    );
}

#[test]
fn a_hot_header_parks_the_head_until_the_lamp_cools() {
    // 50.5 C in the header, then MT reads 49 C and 47 C: XY, ML 00, XY, MH +50 0, MT
    // every 10 s, then XY and MH back. The stream's readings are still returned.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    stream(&script, HOT_HEADER, &[600]);
    queue_position(&script, 32, 274); // XY: the position to come back to
    script.ok(&[]); // ML 0
    queue_position(&script, 0, 274); // XY
    script.ok(&[]); // MH 50 0
    temperature(&script, 784); // 49 C
    temperature(&script, 752); // 47 C
    queue_position(&script, 50, 274); // XY
    script.ok(&[]); // MH -18 0
    let start = script.now();
    let scanned =
        page.scan_stationary(&mut instrument, &mut ScriptedOperator::default(), count(1)).unwrap();
    assert_eq!(scanned.samples.len(), 1);
    assert_eq!(
        script.sent(),
        wire_all(&["CS 1", "XY", "ML 0", "XY", "MH 50 0", "MT", "MT", "XY", "MH -18 0"])
    );
    assert_eq!(script.now().checked_sub(start).unwrap(), Duration::from_secs(10));
    assert_eq!(page.info().cooldown_waits, 1);
}

#[test]
fn a_lamp_already_cool_at_the_first_poll_needs_no_wait_and_no_move_back() {
    // The head is back where it was (a park move that went nowhere): no MH back.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    stream(&script, HOT_HEADER, &[600]);
    queue_position(&script, 50, 274);
    script.ok(&[]);
    queue_position(&script, 0, 274);
    script.ok(&[]);
    temperature(&script, 768); // 48.0 C: cool enough
    queue_position(&script, 50, 274);
    page.scan_stationary(&mut instrument, &mut ScriptedOperator::default(), count(1)).unwrap();
    assert_eq!(script.sent(), wire_all(&["CS 1", "XY", "ML 0", "XY", "MH 50 0", "MT", "XY"]));
    assert!(script.now().is_zero());
}

#[test]
fn a_header_at_fifty_degrees_exactly_is_not_hot() {
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    stream(&script, 800, &[600]); // 50.0 C
    page.scan_stationary(&mut instrument, &mut ScriptedOperator::default(), count(1)).unwrap();
    assert_eq!(script.sent(), wire_all(&["CS 1"]));
    assert_eq!(page.info().cooldown_waits, 0);
}

#[test]
fn a_lamp_that_does_not_cool_gives_up_after_150_seconds() {
    // The lamp stays at 49 C; the read fails with the cool-down timeout within the 163.8 s
    // the lamp timer bridges: MT at 0, 10, ..., 150 s (16 polls); at 150 s another 10 s
    // would pass 150 s. The head is left parked.
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    stream(&script, HOT_HEADER, &[600]);
    queue_position(&script, 32, 274);
    script.ok(&[]);
    queue_position(&script, 0, 274);
    script.ok(&[]);
    for _ in 0..16 {
        temperature(&script, 784);
    }
    let mut operator = ScriptedOperator::default();
    let error = page.scan_stationary(&mut instrument, &mut operator, count(1)).unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::CooldownTimeout));
    let sent = script.sent();
    assert_eq!(sent.iter().filter(|line| *line == "MT").count(), 16);
    assert_eq!(sent.last().map(String::as_str), Some("MT"));
    assert_eq!(script.now(), COOLDOWN_MAX_WAIT);
    assert!(script.now() < Duration::from_millis(163_840));
    // An abort check between every two polls.
    assert_eq!(operator.measuring_calls, 15);
    assert_eq!(page.info().cooldown_waits, 1);
}

#[test]
fn the_cool_down_limit_reads_the_host_clock_in_whole_milliseconds() {
    // The time waited is the host clock now less the clock at entry, both truncated to
    // whole milliseconds. Entered 0.6 ms into the clock's millisecond 0, with 0.3 ms more
    // spent by the first MT: at the 15th poll 140 000.9 ms have passed, which reads as
    // 140 000 ms, so another 10 s does not pass 150 s and a 16th poll is made (the time in
    // nanoseconds, 140 000.3 ms, would have given up there).
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    instrument.sleep(Duration::from_micros(600));
    let mut page = page(&mut instrument, &Options::default());
    stream(&script, HOT_HEADER, &[600]);
    queue_position(&script, 32, 274);
    script.ok(&[]);
    queue_position(&script, 0, 274);
    script.ok(&[]);
    let mut late = crate::test_support::reply(0, &784_u16.to_be_bytes());
    late.extend(crate::test_support::event(0xFF, 6));
    script.delayed_packet(Duration::from_micros(300), &late);
    for _ in 1..16 {
        temperature(&script, 784);
    }
    let error = page
        .scan_stationary(&mut instrument, &mut ScriptedOperator::default(), count(1))
        .unwrap_err();
    assert_eq!(error, Error::Calibration(CalibrationError::CooldownTimeout));
    assert_eq!(script.sent().iter().filter(|line| *line == "MT").count(), 16);
}

#[test]
fn an_abort_between_polls_ends_the_cool_down() {
    let (script, mut instrument) = start(SheetAtStart::NotGripped);
    let mut page = page(&mut instrument, &Options::default());
    stream(&script, HOT_HEADER, &[600]);
    queue_position(&script, 32, 274);
    script.ok(&[]);
    queue_position(&script, 0, 274);
    script.ok(&[]);
    temperature(&script, 784);
    temperature(&script, 784);
    let mut operator = ScriptedOperator::aborting_at(2);
    let error = page.scan_stationary(&mut instrument, &mut operator, count(1)).unwrap_err();
    assert_eq!(error, Error::Aborted(AbortSource::Operator));
    assert_eq!(script.sent(), wire_all(&["CS 1", "XY", "ML 0", "XY", "MH 50 0", "MT", "MT"]));
    assert_eq!(script.now(), Duration::from_secs(10));
}

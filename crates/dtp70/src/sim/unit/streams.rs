//! The three measurement streams, `CS`, `MS` and `AS`, and their records: a header with the
//! dark offsets, readings with the counts of every band, alignment records with one 540 nm
//! count.

use std::time::Duration;

use crate::sim::config::AlignmentStamps;
use crate::sim::fault::StreamTweaks;
use crate::sim::wire::{TOKEN_STREAM_END, TOKEN_STREAM_START, event, frame};
use crate::units::Band;

use super::firmware::{Answer, STATUS_USER_ABORT};
use super::{HeadPosition, Unit, count_u16, i16_bytes, round_i32, seconds};

/// Lamp timer counts per second (5 ms units).
const LAMP_TIMER_PER_SECOND: f64 = 200.0;

impl Unit {
    /// A reading record at head position `head` taken at `at`.
    fn reading(&self, head: HeadPosition, at: Duration) -> [u8; 40] {
        let seen = self.seen(head);
        let mut record = [0_u8; 40];
        for ((band, reflectance), word) in seen.iter().zip(record.as_chunks_mut::<2>().0) {
            word.copy_from_slice(&count_u16(self.counts(*reflectance, band, at)).to_be_bytes());
        }
        let side_sensor = if self.lamp.on {
            let value = (self.optics.side_sensor_lit * self.lamp_drift(at)).trunc();
            // Truncated as the firmware's counter is; clamped to the field.
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped")]
            let value = value.clamp(0.0, f64::from(u16::MAX)) as u16;
            value
        } else {
            self.optics.side_sensor_dark
        };
        let timer = (self.lamp_seconds(at) * LAMP_TIMER_PER_SECOND).trunc();
        // The timer is a 16-bit counter: it wraps.
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "wraps by design"
        )]
        let timer = (timer.clamp(0.0, 1e15) as u64 & 0xFFFF) as u16;
        write_tail(&mut record, side_sensor, timer, head);
        record
    }

    /// A stream's header record: the dark offsets, the lamp temperature, the position.
    fn header(&self, temperature: u16) -> [u8; 40] {
        let mut record = [0_u8; 40];
        for (word, offset) in
            record.as_chunks_mut::<2>().0.iter_mut().zip(self.optics.header_dark_offsets)
        {
            word.copy_from_slice(&offset.to_be_bytes());
        }
        write_tail(&mut record, 0, temperature, self.head);
        record
    }

    /// Time between readings at the sample rate.
    fn reading_interval(&self) -> Duration {
        seconds(1.0 / f64::from(self.sample_rate.max(1)))
    }

    /// `CS n`: a header and n readings where the head is.
    pub(super) fn stationary(
        &mut self,
        reply_id: u8,
        ready: Duration,
        count: u16,
        tweaks: &StreamTweaks,
    ) -> Answer {
        let (events_before, start) = self.lamp_for_stream(ready, false);
        let interval = self.reading_interval();
        let mut frames = vec![
            (start, event(reply_id, TOKEN_STREAM_START)),
            (
                start,
                frame(
                    reply_id,
                    0,
                    &self.header(
                        tweaks.header_temperature.unwrap_or(self.constants.header_temperature),
                    ),
                ),
            ),
        ];
        if let Some(oversized) = tweaks.oversized {
            let payload = vec![0_u8; usize::try_from(oversized.frame_bytes).unwrap_or(0)];
            for _ in 0..oversized.frames {
                frames.push((start, frame(reply_id, 0, &payload)));
            }
        }
        for index in 0..u32::from(count) {
            let at = start.saturating_add(interval.saturating_mul(index));
            frames.push((at, frame(reply_id, 0, &self.reading(self.head, at))));
        }
        let end_at = start.saturating_add(interval.saturating_mul(u32::from(count)));
        frames.push((end_at, event(reply_id, TOKEN_STREAM_END)));
        Answer::Stream { frames, end_at, events_before }
    }

    /// `MS dx dy`: a header, then a reading every interval while the head moves.
    pub(super) fn moving(
        &mut self,
        reply_id: u8,
        ready: Duration,
        dx: i32,
        dy: i32,
        tweaks: &StreamTweaks,
    ) -> Answer {
        self.location = None;
        let (events_before, start) = self.lamp_for_stream(ready, false);
        let from = self.head;
        let speed = f64::from(self.head_speed.max(1));
        let rate = f64::from(self.sample_rate.max(1));
        let distance = f64::from(dx.unsigned_abs());
        let interval = self.reading_interval();
        let count = (distance / (speed / rate)).ceil() + 1.0;
        // At most a few hundred thousand readings for any i32 move.
        #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped")]
        let count = count.clamp(1.0, f64::from(u32::MAX)) as u32;
        let sign = if dx > 0 { 1 } else { -1 };
        let mut frames = vec![
            (start, event(reply_id, TOKEN_STREAM_START)),
            (
                start,
                frame(
                    reply_id,
                    0,
                    &self.header(
                        tweaks.header_temperature.unwrap_or(self.constants.header_temperature),
                    ),
                ),
            ),
        ];
        let mut aborted_at = None;
        for index in 0..count {
            let travelled = (f64::from(index) * speed / rate).min(distance);
            let fraction = if distance > 0.0 { travelled / distance } else { 0.0 };
            let head = HeadPosition {
                x: from
                    .x
                    .saturating_add(sign * round_i32(travelled))
                    .min(self.mechanics.x_stop.get()),
                y: from.y.saturating_add(round_i32(fraction * f64::from(dy))),
            };
            let at = start.saturating_add(interval.saturating_mul(index));
            if tweaks.abort && index == count / 2 {
                frames.push((at, frame(reply_id, STATUS_USER_ABORT, &[])));
                aborted_at = Some((head, at));
                break;
            }
            if self.reading_dropped(head, tweaks) {
                continue;
            }
            frames.push((at, frame(reply_id, 0, &self.reading(head, at))));
        }
        let end_at = if let Some((head, at)) = aborted_at {
            self.head = head;
            at
        } else {
            self.head = HeadPosition {
                x: from.x.saturating_add(dx).min(self.mechanics.x_stop.get()),
                y: from.y.saturating_add(dy),
            };
            let end_at = start.saturating_add(interval.saturating_mul(count));
            frames.push((end_at, event(reply_id, TOKEN_STREAM_END)));
            end_at
        };
        self.extremes.reverse(dy);
        self.extremes.track(self.head);
        Answer::Stream { frames, end_at, events_before }
    }

    /// Whether an injected gap drops the reading at head position `head`.
    fn reading_dropped(&self, head: HeadPosition, tweaks: &StreamTweaks) -> bool {
        if tweaks.drop_readings.is_empty() {
            return false;
        }
        let Some(sheet) = self.gripped_sheet() else { return false };
        let chart_x = sheet.paper_to_chart(sheet.view().paper_point(self.head_point(head))).x;
        tweaks.drop_readings.iter().any(|gap| {
            chart_x > gap.from
                && chart_x < gap.to
                && gap.min_head_speed.is_none_or(|min| self.head_speed >= min)
        })
    }

    /// `AS 540 n dir 0`: one 540 nm count per tick while the head or the paper moves.
    pub(super) fn alignment(
        &mut self,
        reply_id: u8,
        ready: Duration,
        steps: u16,
        direction: u8,
        tweaks: &StreamTweaks,
    ) -> Answer {
        self.location = None;
        let (events_before, start) = self.lamp_for_stream(ready, true);
        let (step_x, step_y) = match direction {
            0 => (1, 0),
            1 => (-1, 0),
            2 => (0, 1),
            _ => (0, -1),
        };
        let step_time = self
            .timing
            .alignment_step
            .unwrap_or_else(|| seconds(1.0 / f64::from(self.head_speed.max(1))));
        let first = match self.alignment_stamps {
            AlignmentStamps::FromStart => 0,
            AlignmentStamps::FirstStep => 1,
        };
        let divisor = i32::from(self.constants.alignment_divisor);
        let from = self.head;
        let mut frames = vec![(start, event(reply_id, TOKEN_STREAM_START))];
        for index in 0..u32::from(steps) {
            let step = i32::try_from(index).unwrap_or(i32::MAX).saturating_add(first);
            let x = from.x.saturating_add(step_x * step);
            let y = from.y.saturating_add(step_y * step);
            let at = start.saturating_add(step_time.saturating_mul(index));
            let count = tweaks.flat_alignment.unwrap_or_else(|| {
                let seen = self.aperture(HeadPosition {
                    x: x.saturating_sub(tweaks.alignment_shift.get()),
                    y,
                });
                count_u16(self.counts(seen[Band::ALIGNMENT], Band::ALIGNMENT, at))
            });
            let record = [
                count.to_be_bytes(),
                i16_bytes(step_x * step * divisor),
                i16_bytes(step_y * step * divisor),
            ]
            .concat();
            frames.push((at, frame(reply_id, 0, &record)));
        }
        let end_at = start.saturating_add(step_time.saturating_mul(u32::from(steps)));
        frames.push((end_at, event(reply_id, TOKEN_STREAM_END)));
        let steps = i32::from(steps);
        self.head = HeadPosition {
            x: from.x.saturating_add(step_x * steps),
            y: from.y.saturating_add(step_y * steps),
        };
        self.extremes.reverse(step_y * steps);
        self.extremes.track(self.head);
        Answer::Stream { frames, end_at, events_before }
    }
}

/// Words 16 to 19 of a record: two words, then the head position.
fn write_tail(record: &mut [u8; 40], word16: u16, word17: u16, head: HeadPosition) {
    let tail =
        [word16.to_be_bytes(), word17.to_be_bytes(), i16_bytes(head.x), i16_bytes(head.y)].concat();
    if let Some(target) = record.get_mut(32..) {
        target.copy_from_slice(&tail);
    }
}

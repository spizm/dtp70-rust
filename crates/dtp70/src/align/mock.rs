//! A mock instrument for the alignment tests: the sheet renderer and the commands the
//! alignment sends (`XY`, `MH`, `ML`, `AF`, `GP`, `AS`), ported from the C driver's
//! device-free test mock (`driver/test/dtp70_mock.c`) so that the command sequence of
//! `letter-sequence.txt` can be compared. Only what the alignment needs; it is not the
//! simulated instrument.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use crate::instrument::Instrument;
use crate::mechanism::SheetAtStart;
use crate::test_support::{event, frame};
use crate::transport::{Clock, PACKET_SIZE, Transport, TransportError};

/// The mock's `SF` raw values, as the unit's.
pub(super) const SF_RAW: (u16, u16) = (8198, 3459);

/// mm per X tick.
const SFX: f64 = 8198.0 / 32768.0;

/// mm per Y tick.
const SFY: f64 = 3459.0 / 32768.0;

/// The plaque's white count at 540 nm.
const PLAQUE_COUNTS_540: f64 = 18022.0;

/// The fixed locations `ML` goes to, X ticks.
const LOCATION_X: [i32; 4] = [0, 32, -2, 86];

/// The chart printed on the sheet, in paper mm from the sheet's left and top edges.
#[derive(Debug, Clone, Copy)]
pub(super) struct PaperChart {
    pub(super) cols: usize,
    pub(super) rows: usize,
    pub(super) patch_count: usize,
    pub(super) pitch_x: f64,
    pub(super) pitch_y: f64,
    pub(super) left_x: f64,
    pub(super) top_y: f64,
}

impl PaperChart {
    /// The Letter calibration sheet.
    pub(super) fn letter() -> Self {
        Self {
            cols: 14,
            rows: 6,
            patch_count: 84,
            pitch_x: 10.0,
            pitch_y: 10.0,
            left_x: 215.9 / 2.0 - 70.0,
            top_y: 160.0,
        }
    }
}

/// The mock's state, shared by the transport, the clock and the test.
#[derive(Debug)]
pub(super) struct MockState {
    pub(super) x: i32,
    pub(super) y: i32,
    lamp: bool,
    /// The lamp mode: an `AS` lights the lamp only with 1.
    pub(super) lm: u8,
    tsec: f64,
    pub(super) af: u8,
    pub(super) xo: f64,
    pub(super) yo: f64,
    ca: f64,
    sa: f64,
    cx: f64,
    cy: f64,
    pub(super) chart: PaperChart,
    pub(super) sheet_w: f64,
    sheet_l: f64,
    /// The next vertical scans see no contrast.
    pub(super) as_blank: u32,
    /// Horizontal scans see no contrast.
    pub(super) blank_horizontal: bool,
    /// Left to right scans see the chart this many ticks to the right.
    pub(super) lr_shift_ticks: i32,
    /// Every scan ends this many ticks beyond its end.
    pub(super) as_overrun: i32,
    /// A diagonal `MH` ends one tick short in X, as seen on the unit.
    pub(super) diag_miss_x: bool,
    /// The commands received, as `letter-sequence.txt` writes them.
    pub(super) sent: Vec<String>,
    /// Where each `AS` started.
    pub(super) as_starts: Vec<(i32, i32)>,
    /// The lowest head X reached.
    pub(super) min_x: i32,
    /// The largest reverse feed of one `MH`, ticks.
    pub(super) max_back: i32,
    packets: VecDeque<Vec<u8>>,
    now: Duration,
}

/// The mock, as the test holds it.
#[derive(Debug, Clone)]
pub(super) struct Mock(pub(super) Rc<RefCell<MockState>>);

/// The mock's transport.
#[derive(Debug)]
pub(super) struct MockTransport(Mock);

/// The mock's clock.
#[derive(Debug)]
pub(super) struct MockClock(Mock);

fn i32_at(payload: &[u8], at: usize) -> i32 {
    payload
        .get(at..at + 4)
        .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
        .map_or(0, i32::from_be_bytes)
}

fn u16_at(payload: &[u8], at: usize) -> u16 {
    payload
        .get(at..at + 2)
        .and_then(|bytes| <[u8; 2]>::try_from(bytes).ok())
        .map_or(0, u16::from_be_bytes)
}

impl MockState {
    /// Places the sheet at offset (xo, yo) mm, rotated `th_deg` about the grid centre.
    pub(super) fn place(&mut self, xo: f64, yo: f64, th_deg: f64) {
        let th = th_deg * std::f64::consts::PI / 180.0;
        self.xo = xo;
        self.yo = yo;
        self.ca = th.cos();
        self.sa = th.sin();
        self.cx = self.chart.left_x + self.chart.cols as f64 * self.chart.pitch_x / 2.0;
        self.cy = self.chart.top_y + self.chart.rows as f64 * self.chart.pitch_y / 2.0;
    }

    /// The true mapping offset of the placed sheet, chart x from the centre line: the
    /// chart point at instrument (0, 0), and the rotation.
    pub(super) fn true_offset(&self) -> (f64, f64) {
        let ox = self.xo + self.cx;
        let oy = self.yo + self.cy;
        (
            self.cx - (self.ca * ox - self.sa * oy) - self.sheet_w / 2.0,
            self.cy - (self.sa * ox + self.ca * oy),
        )
    }

    fn advance(&mut self, ms: f64) {
        self.tsec += ms / 1000.0;
        self.now += Duration::from_secs_f64(ms / 1000.0);
    }

    fn paper_value() -> f64 {
        0.82 * (0.95 + 0.1 * 7.0 / 15.0)
    }

    /// Reflectance of the sheet at paper (x, y), 540 nm.
    fn chart_reflectance(&self, x: f64, y: f64) -> f64 {
        let chart = &self.chart;
        let grid_right = chart.left_x + chart.cols as f64 * chart.pitch_x;
        let grid_bottom = chart.top_y + chart.rows as f64 * chart.pitch_y;
        if x < 0.0 || x > self.sheet_w || y < 0.0 || y > self.sheet_l {
            return 0.05; // The backer.
        }
        if y >= chart.top_y && y < grid_bottom {
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "test")]
            let row = ((y - chart.top_y) / chart.pitch_y).floor() as usize;
            if (x >= chart.left_x - chart.pitch_x && x < chart.left_x)
                || (x >= grid_right && x < grid_right + chart.pitch_x)
            {
                return if row.is_multiple_of(2) { 0.03 } else { Self::paper_value() };
            }
            if x >= chart.left_x && x < grid_right {
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "test")]
                let col = ((x - chart.left_x) / chart.pitch_x).floor() as usize;
                if col * chart.rows + row >= chart.patch_count {
                    return Self::paper_value();
                }
                let base = 0.05 + 0.06 * ((row * 5 + col * 3) % 11) as f64;
                return base * (0.9 + 0.2 * 7.0 / 15.0);
            }
        }
        Self::paper_value()
    }

    fn instrument_to_paper(&self, ix: f64, iy: f64) -> (f64, f64) {
        let vx = ix - self.xo - self.cx;
        let vy = iy - self.yo - self.cy;
        (self.ca * vx - self.sa * vy + self.cx, self.sa * vx + self.ca * vy + self.cy)
    }

    /// The mean over a 3.4 mm round aperture centred at instrument mm (ix, iy).
    fn aperture_reflectance(&self, ix: f64, iy: f64) -> f64 {
        let mut sum = 0.0;
        let mut count = 0;
        for i in -6_i32..=6 {
            for j in -6_i32..=6 {
                if i * i + j * j > 36 {
                    continue;
                }
                let (px, py) = self.instrument_to_paper(
                    ix + f64::from(i) * 1.7 / 6.0,
                    iy + f64::from(j) * 1.7 / 6.0,
                );
                sum += self.chart_reflectance(px, py);
                count += 1;
            }
        }
        sum / f64::from(count)
    }

    /// The 540 nm count at head (x, y) ticks.
    fn counts(&self, x: i32, y: i32) -> f64 {
        let drift = 1.0 - 0.0002 * self.tsec;
        let reflectance = self.aperture_reflectance(f64::from(x) * SFX, f64::from(y) * SFY);
        let plaque = (78_450_000.0 + 7.0 * 20.0 * 40000.0) / 1e8;
        150.0
            + (if self.lamp { drift } else { 0.0 }) * reflectance / plaque
                * (PLAQUE_COUNTS_540 - 150.0)
    }

    fn reply(&mut self, status: u8, payload: &[u8]) {
        let mut bytes = frame(0x02, status, payload);
        bytes.extend(event(0xFF, 6));
        self.queue(&bytes);
    }

    fn queue(&mut self, bytes: &[u8]) {
        for packet in bytes.chunks(PACKET_SIZE) {
            self.packets.push_back(packet.to_vec());
        }
    }

    fn track(&mut self) {
        self.min_x = self.min_x.min(self.x);
    }

    fn alignment_scan(&mut self, payload: &[u8]) {
        let (count, direction) = (i32::from(u16_at(payload, 2)), payload.get(4).copied());
        let (step_x, step_y) = match direction {
            Some(0) => (1, 0),
            Some(1) => (-1, 0),
            Some(2) => (0, 1),
            _ => (0, -1),
        };
        let (start_x, start_y) = (self.x, self.y);
        self.as_starts.push((start_x, start_y));
        let vertical = step_y != 0;
        let blank = (vertical && self.as_blank > 0) || (!vertical && self.blank_horizontal);
        if vertical && self.as_blank > 0 {
            self.as_blank -= 1;
        }
        if !self.lamp && self.lm == 1 {
            self.lamp = true;
            self.tsec = 0.0;
        }
        let mut bytes = event(0x06, 1);
        let af = i32::from(self.af);
        for k in 0..count {
            let x = start_x + step_x * k;
            let y = start_y + step_y * k;
            let shift = if direction == Some(0) { self.lr_shift_ticks } else { 0 };
            let value = if blank { 9000.0 } else { self.counts(x - shift, y) };
            #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "test")]
            let counts = value.round() as u16;
            #[expect(clippy::cast_possible_truncation, reason = "test")]
            let (record_x, record_y) = ((step_x * k * af) as i16, (step_y * k * af) as i16);
            let record =
                [counts.to_be_bytes(), record_x.to_be_bytes(), record_y.to_be_bytes()].concat();
            bytes.extend(frame(0x06, 0, &record));
            self.advance(10.0);
        }
        bytes.extend(event(0x06, 2));
        bytes.extend(event(0xFF, 6));
        self.queue(&bytes);
        self.x = start_x + step_x * (count + self.as_overrun);
        self.y = start_y + step_y * (count + self.as_overrun);
        self.track();
    }

    fn receive(&mut self, frame: &[u8]) {
        let size = u32::from_be_bytes([
            frame.get(1).copied().unwrap_or(0),
            frame.get(2).copied().unwrap_or(0),
            frame.get(3).copied().unwrap_or(0),
            frame.get(4).copied().unwrap_or(0),
        ]);
        let mnemonic: String = frame.iter().skip(5).take(2).map(|&b| char::from(b)).collect();
        let payload: Vec<u8> = frame.iter().skip(7).take(size as usize).copied().collect();
        self.sent.push(match mnemonic.as_str() {
            "MH" => format!("MH {} {}", i32_at(&payload, 0), i32_at(&payload, 4)),
            "AS" => format!(
                "AS {} {} {} {}",
                u16_at(&payload, 0),
                u16_at(&payload, 2),
                payload.get(4).copied().unwrap_or(0),
                payload.get(5).copied().unwrap_or(0)
            ),
            _ if payload.is_empty() => mnemonic.clone(),
            _ => format!(
                "{mnemonic} {}",
                payload.iter().map(u8::to_string).collect::<Vec<_>>().join(" ")
            ),
        });
        self.advance(50.0);
        match mnemonic.as_str() {
            "AS" => self.alignment_scan(&payload),
            "XY" => {
                #[expect(clippy::cast_possible_truncation, reason = "test")]
                let reply = [(self.x as i16).to_be_bytes(), (self.y as i16).to_be_bytes()].concat();
                self.reply(0, &reply);
            }
            "AF" => {
                let af = self.af;
                self.reply(0, &[af]);
            }
            "GP" => {
                self.x = 0;
                self.y = 274;
                self.advance(90.0);
                self.reply(0, &[]);
            }
            "ML" => {
                let location = usize::from(payload.first().copied().unwrap_or(0) & 3);
                self.x = LOCATION_X.get(location).copied().unwrap_or(0);
                self.advance(200.0);
                self.reply(0, &[]);
            }
            "MH" => {
                let (dx, dy) = (i32_at(&payload, 0), i32_at(&payload, 4));
                self.x += dx;
                self.y += dy;
                if self.diag_miss_x && dx != 0 && dy != 0 {
                    self.x -= 1;
                }
                self.max_back = self.max_back.max(-dy);
                self.advance(f64::from(dx.abs() + dy.abs()) + 20.0);
                self.track();
                self.reply(0, &[]);
            }
            _ => self.reply(0x01, &[]),
        }
    }
}

impl Mock {
    /// The Letter calibration sheet at carriage offset (xo, yo) mm, not rotated, AF 8,
    /// the lamp mode on and the lamp off.
    pub(super) fn letter(xo: f64, yo: f64) -> Self {
        let mut state = MockState {
            x: 0,
            y: 0,
            lamp: false,
            lm: 1,
            tsec: 0.0,
            af: 8,
            xo: 0.0,
            yo: 0.0,
            ca: 1.0,
            sa: 0.0,
            cx: 0.0,
            cy: 0.0,
            chart: PaperChart::letter(),
            sheet_w: 215.9,
            sheet_l: 279.4,
            as_blank: 0,
            blank_horizontal: false,
            lr_shift_ticks: 0,
            as_overrun: 0,
            diag_miss_x: false,
            sent: Vec::new(),
            as_starts: Vec::new(),
            min_x: i32::MAX,
            max_back: 0,
            packets: VecDeque::new(),
            now: Duration::ZERO,
        };
        state.place(xo, yo, 0.0);
        Self(Rc::new(RefCell::new(state)))
    }

    /// A session on the mock.
    pub(super) fn instrument(&self) -> Instrument<MockTransport, MockClock> {
        Instrument::new(
            MockTransport(self.clone()),
            MockClock(self.clone()),
            SheetAtStart::NotGripped,
        )
    }

    /// The commands received so far.
    pub(super) fn sent(&self) -> Vec<String> {
        self.0.borrow().sent.clone()
    }
}

impl Transport for MockTransport {
    fn write(&mut self, frame: &[u8], _timeout: Duration) -> Result<usize, TransportError> {
        self.0.0.borrow_mut().receive(frame);
        Ok(frame.len())
    }

    fn read_packet(
        &mut self,
        packet: &mut [u8; PACKET_SIZE],
        timeout: Duration,
    ) -> Result<usize, TransportError> {
        let mut state = self.0.0.borrow_mut();
        let Some(bytes) = state.packets.pop_front() else {
            state.now += timeout;
            return Err(TransportError::Timeout);
        };
        for (slot, byte) in packet.iter_mut().zip(&bytes) {
            *slot = *byte;
        }
        Ok(bytes.len())
    }
}

impl Clock for MockClock {
    fn now(&self) -> Duration {
        self.0.0.borrow().now
    }

    fn sleep(&mut self, duration: Duration) {
        self.0.0.borrow_mut().now += duration;
    }
}

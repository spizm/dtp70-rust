//! Helpers shared by the integration tests. Not a test file itself.

#![allow(dead_code, reason = "each test file uses some of the helpers")]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a failure stops the test where it happens"
)]

use std::path::PathBuf;

pub(crate) mod flow;
pub(crate) mod process;

use dtp70_cli::output::Timestamp;

/// A chart and the `.ti3` that `ArgyllCMS` `chartread` wrote when it was
/// measured on the instrument.
pub(crate) struct Fixture {
    /// The name of both files without the extension.
    pub(crate) name: &'static str,
    /// Patches in the chart.
    pub(crate) patches: usize,
    /// Passes of each sheet (`PASSES_IN_STRIPS2`).
    pub(crate) passes: &'static [usize],
    /// Steps per pass.
    pub(crate) steps: usize,
    /// The `CREATED` of the `.ti3`: year, month, day, hour, minute, second.
    pub(crate) created: (i32, u8, u8, u8, u8, u8),
}

impl Fixture {
    /// The `.ti3`'s `CREATED` as a timestamp.
    pub(crate) fn timestamp(&self) -> Timestamp {
        let (year, month, day, hour, minute, second) = self.created;
        Timestamp::new(year, month, day, hour, minute, second).unwrap()
    }

    /// The text of the chart.
    pub(crate) fn ti2(&self) -> String {
        read(&format!("{}.ti2", self.name))
    }

    /// The text of the `.ti3` chartread wrote.
    pub(crate) fn ti3(&self) -> String {
        read(&format!("{}.ti3", self.name))
    }
}

/// The fixtures: charts measured on the instrument, with the `.ti3` files
/// `ArgyllCMS` `chartread` wrote.
pub(crate) const FIXTURES: [Fixture; 5] = [
    Fixture {
        name: "calsheet",
        patches: 84,
        passes: &[14],
        steps: 6,
        created: (2026, 11, 20, 18, 42, 8),
    },
    Fixture {
        name: "val77",
        patches: 77,
        passes: &[7],
        steps: 11,
        created: (2026, 11, 20, 20, 6, 3),
    },
    Fixture {
        name: "test400",
        patches: 400,
        passes: &[16, 3],
        steps: 22,
        created: (2026, 11, 20, 18, 56, 29),
    },
    Fixture {
        name: "ramps",
        patches: 176,
        passes: &[8],
        steps: 22,
        created: (2026, 11, 21, 10, 0, 9),
    },
    Fixture {
        name: "xerox-c600-rgb",
        patches: 1122,
        passes: &[17, 17, 17],
        steps: 22,
        created: (2026, 11, 21, 10, 58, 18),
    },
];

/// The path of a file in `tests/fixtures`.
pub(crate) fn path(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(file)
}

/// The text of a file in `tests/fixtures`.
pub(crate) fn read(file: &str) -> String {
    std::fs::read_to_string(path(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

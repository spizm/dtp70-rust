//! The CGATS reader and writer against the files Argyll wrote on the
//! instrument.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

mod common;

use common::FIXTURES;
use dtp70_cli::cgats::{Cell, Document};

#[test]
fn every_ti3_is_rewritten_byte_for_byte() {
    for fixture in &FIXTURES {
        let text = fixture.ti3();
        let document = Document::parse(&text).unwrap();
        assert_eq!(document.identifier, "CTI3");
        assert_eq!(document.tables.len(), 1);
        assert_eq!(document.to_text().unwrap(), text, "{}.ti3", fixture.name);
    }
}

/// The charts `printtarg` wrote are rewritten identically. The calibration
/// sheet is not one of them: the C project's own script made it, with other
/// number formatting.
#[test]
fn printtarg_ti2_files_are_rewritten_byte_for_byte() {
    for fixture in FIXTURES.iter().filter(|f| f.name != "calsheet") {
        let text = fixture.ti2();
        let document = Document::parse(&text).unwrap();
        assert_eq!(document.identifier, "CTI2");
        assert_eq!(document.to_text().unwrap(), text, "{}.ti2", fixture.name);
    }
}

#[test]
fn ti2_structure() {
    for fixture in &FIXTURES {
        let document = Document::parse(&fixture.ti2()).unwrap();
        let table = document.first_table().unwrap();
        assert_eq!(table.rows().len(), fixture.patches, "{}", fixture.name);
        assert_eq!(table.field_index("SAMPLE_ID"), Some(0));
        assert_eq!(table.field_index("SAMPLE_LOC"), Some(1));
        // Ids are whole numbers, locations are quoted text, values are reals.
        let row = &table.rows()[0];
        assert!(matches!(row[0], Cell::Integer(_)), "{}", fixture.name);
        assert!(matches!(row[1], Cell::Quoted(_)));
        assert!(matches!(row[2], Cell::Real(_)));
        for keyword in ["XY_ORIGIN", "XY_PASS_INCREMENT", "XY_STEP_INCREMENT", "XY_SHEET_SIZE"] {
            let numbers = dtp70_cli::cgats::parse_numbers(table.keyword(keyword).unwrap()).unwrap();
            assert_eq!(numbers.len(), 2, "{keyword}");
        }
    }
}

//! Tests of the CGATS reader and writer.

use super::*;

fn parse(text: &str) -> Document {
    Document::parse(text).unwrap_or_else(|e| panic!("{e}"))
}

fn problem(text: &str) -> ParseError {
    Document::parse(text).expect_err("should not parse")
}

#[test]
fn crlf_comments_quotes_and_keyword_declarations() {
    let doc = parse(
        "CTI2   \r\n\r\n# a comment\r\nDESCRIPTOR \"say \"\"hi\"\" # not a comment\"\r\n\
         COUNT 7 # trailing comment\r\nKEYWORD \"EXTRA\"\r\nEXTRA \"x y\"\r\n\r\n\
         NUMBER_OF_FIELDS 3\r\nBEGIN_DATA_FORMAT\r\nSAMPLE_ID SAMPLE_LOC VALUE\r\n\
         END_DATA_FORMAT\r\nNUMBER_OF_SETS 2\r\nBEGIN_DATA\r\n\
         1 \"A 1\" 5\r\nA2 \"say \"\"x\"\"\" -2.5e-3\r\nEND_DATA\r\n",
    );
    let table = doc.first_table().unwrap();
    assert_eq!(table.keyword("DESCRIPTOR"), Some("say \"hi\" # not a comment"));
    assert_eq!(table.keyword("COUNT"), Some("7"));
    assert_eq!(table.keyword("EXTRA"), Some("x y"));
    assert_eq!(table.keywords().len(), 3);
    assert_eq!(table.rows().len(), 2);
    // Column kinds are inferred from all the cells of a column.
    assert_eq!(table.cell(0, 0), Some(&Cell::Text("1".into())));
    assert_eq!(table.cell(1, 1), Some(&Cell::Quoted("say \"x\"".into())));
    assert_eq!(table.cell(0, 2), Some(&Cell::Real(5.0)));
    assert_eq!(table.cell(1, 2), Some(&Cell::Real(-0.0025)));
}

#[test]
fn several_tables_with_and_without_the_repeated_identifier() {
    let doc = parse(
        "CTI3\nA \"1\"\nNUMBER_OF_FIELDS 1\nBEGIN_DATA_FORMAT\nX\nEND_DATA_FORMAT\n\
         BEGIN_DATA\n1\n2\nEND_DATA\nB \"2\"\nNUMBER_OF_FIELDS 1\nBEGIN_DATA_FORMAT\nY\n\
         END_DATA_FORMAT\nBEGIN_DATA\n3\nEND_DATA\nCTI3\nC \"3\"\n",
    );
    assert_eq!(doc.tables.len(), 3);
    assert_eq!(doc.tables[0].rows().len(), 2);
    assert_eq!(doc.tables[1].rows().len(), 1);
    assert_eq!(doc.tables[2].keywords().len(), 1);
    assert_eq!(doc.tables[0].cell(0, 0), Some(&Cell::Integer(1)));
}

#[test]
fn byte_order_mark_is_ignored() {
    let doc = parse("\u{feff}CTI3\nA \"1\"\n");
    assert_eq!(doc.identifier, "CTI3");
}

#[test]
fn errors_say_what_and_where() {
    let e = problem("");
    assert_eq!(e.problem, ParseProblem::Empty);

    let e = problem("CTI3\nKEY");
    assert_eq!(e.line, 2);
    assert!(matches!(e.problem, ParseProblem::KeywordWithoutValue { ref name } if name == "KEY"));

    let e = problem(
        "CTI3\nNUMBER_OF_FIELDS 2\nBEGIN_DATA_FORMAT\nA B\nEND_DATA_FORMAT\nBEGIN_DATA\n1 2\n3\nEND_DATA\n",
    );
    assert_eq!(e.problem, ParseProblem::ShortRow { found: 1, expected: 2 });
    assert!(e.to_string().starts_with("line 9: "), "{e}");

    let e = problem(
        "CTI3\nNUMBER_OF_SETS 5\nNUMBER_OF_FIELDS 1\nBEGIN_DATA_FORMAT\nA\nEND_DATA_FORMAT\nBEGIN_DATA\n1\nEND_DATA\n",
    );
    assert_eq!(e.problem, ParseProblem::SetCountMismatch { declared: 5, found: 1 });

    let e =
        problem("CTI3\nNUMBER_OF_FIELDS 1\nBEGIN_DATA_FORMAT\nA\nEND_DATA_FORMAT\nBEGIN_DATA\n1\n");
    assert!(matches!(e.problem, ParseProblem::UnexpectedEnd { .. }));

    let e = problem("CTI3\nNUMBER_OF_FIELDS 3\nBEGIN_DATA_FORMAT\nA\nEND_DATA_FORMAT\n");
    assert!(matches!(e.problem, ParseProblem::FieldCountMismatch { declared: 3, found: 1 }));

    let e = problem("CTI3\nBEGIN_DATA_FORMAT\nA\nEND_DATA_FORMAT\n");
    assert_eq!(e.problem, ParseProblem::MissingData);

    let e = problem("CTI3\nBEGIN_DATA\n1\nEND_DATA\n");
    assert_eq!(e.problem, ParseProblem::DataBeforeFields);

    let e = problem("CTI3\nNAME \"never closed\n");
    assert_eq!((e.line, e.problem), (2, ParseProblem::UnterminatedString));

    let e = problem("\"CTI3\"\n");
    assert_eq!(e.problem, ParseProblem::QuotedIdentifier);

    let e = problem("CTI3\nNUMBER_OF_SETS many\n");
    assert!(matches!(e.problem, ParseProblem::BadCount { keyword: "NUMBER_OF_SETS", .. }));

    let e = problem("CTI3\nEND_DATA\n");
    assert!(matches!(e.problem, ParseProblem::Unexpected { .. }));

    let e = problem(
        "CTI3\nNUMBER_OF_FIELDS 1\nBEGIN_DATA_FORMAT\nA\nEND_DATA_FORMAT\nBEGIN_DATA\n1e999\nEND_DATA\n",
    );
    assert_eq!(e.line, 7);
    assert!(matches!(e.problem, ParseProblem::NumberOutOfRange { .. }));
}

#[test]
fn hostile_inputs_do_not_panic() {
    // A lone word, or an identifier and a comment, is a document without tables.
    for (text, identifier) in [("\0", "\0"), ("CTI3\n#", "CTI3")] {
        let document = parse(text);
        assert_eq!(document.identifier, identifier, "{text:?}");
        assert!(document.tables.is_empty(), "{text:?}");
    }
    // Text that is not ASCII is taken as it is.
    let document = parse("é\néé \"é\"\n");
    assert_eq!(document.identifier, "é");
    assert_eq!(document.first_table().unwrap().keyword("éé"), Some("é"));
    // The rest are refused, at the line where they go wrong.
    for (text, line, expected) in [
        ("CTI3\n\"", 2, ParseProblem::UnterminatedString),
        ("CTI3\nNUMBER_OF_FIELDS", 2, ParseProblem::UnexpectedEnd { what: "a NUMBER_OF count" }),
        ("CTI3\nBEGIN_DATA_FORMAT", 2, ParseProblem::UnexpectedEnd { what: "the field list" }),
        ("CTI3\n\"\"\"", 2, ParseProblem::UnterminatedString),
        (
            "CTI3\nBEGIN_DATA_FORMAT END_DATA_FORMAT BEGIN_DATA END_DATA",
            2,
            ParseProblem::DataBeforeFields,
        ),
        (
            "CTI3\nNUMBER_OF_FIELDS 99999999999999999999\n",
            2,
            ParseProblem::BadCount {
                keyword: "NUMBER_OF_FIELDS",
                found: "99999999999999999999".into(),
            },
        ),
        // A byte order mark alone is white space.
        ("\u{feff}", 1, ParseProblem::Empty),
    ] {
        let error = problem(text);
        assert_eq!((error.line, error.problem), (line, expected), "{text:?}");
    }
}

#[test]
fn writer_layout_and_quoting() {
    let mut table = Table::new(
        vec![Keyword { name: "NOTE".into(), value: "say \"hi\"".into() }],
        vec!["ID".into(), "LOC".into(), "V".into(), "N".into()],
    )
    .unwrap();
    table
        .push_row(vec![
            Cell::Text("a b".into()),
            Cell::Quoted("A1".into()),
            Cell::Real(77.887_823_45),
            Cell::Integer(7),
        ])
        .unwrap();
    table
        .push_row(vec![
            Cell::Text("x".into()),
            Cell::Quoted("B2".into()),
            Cell::Real(0.0),
            Cell::Integer(-1),
        ])
        .unwrap();
    let doc = Document { identifier: "CTI3".into(), tables: vec![table] };
    assert_eq!(
        doc.to_text().unwrap(),
        "CTI3   \n\nNOTE \"say \"\"hi\"\"\"\n\nNUMBER_OF_FIELDS 4\nBEGIN_DATA_FORMAT\nID LOC V N \n\
         END_DATA_FORMAT\n\nNUMBER_OF_SETS 2\nBEGIN_DATA\n\"a b\" \"A1\" 77.88782 7 \nx \"B2\" 0.00000 -1 \nEND_DATA\n"
    );
}

#[test]
fn writer_refuses_what_it_cannot_write() {
    assert!(Table::new(vec![], vec!["two words".into()]).is_err());
    assert!(
        Table::new(vec![Keyword { name: String::new(), value: String::new() }], vec![]).is_err()
    );
    let mut table = Table::new(vec![], vec!["A".into()]).unwrap();
    assert_eq!(table.push_row(vec![]), Err(RowLengthError { expected: 1, found: 0 }));
    table.push_row(vec![Cell::Real(f64::NAN)]).unwrap();
    let doc = Document { identifier: "CTI3".into(), tables: vec![table] };
    assert_eq!(doc.to_text(), Err(NotFinite));
}

#[test]
fn two_tables_are_separated_by_a_blank_line() {
    let text = "CTI3   \n\n\nNUMBER_OF_FIELDS 1\nBEGIN_DATA_FORMAT\nA \nEND_DATA_FORMAT\n\n\
                NUMBER_OF_SETS 1\nBEGIN_DATA\n1 \nEND_DATA\n\nCTI3   \n\nB \"x\"\n\n\
                NUMBER_OF_FIELDS 1\nBEGIN_DATA_FORMAT\nC \nEND_DATA_FORMAT\n\nNUMBER_OF_SETS 1\n\
                BEGIN_DATA\n2.5000 \nEND_DATA\n";
    let doc = parse(text);
    assert_eq!(doc.tables.len(), 2);
    assert_eq!(doc.to_text().unwrap(), text.replace("2.5000", "2.500000"));
}

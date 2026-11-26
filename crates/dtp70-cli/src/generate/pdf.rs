//! The print file: a PDF of filled rectangles and short labels.
//!
//! Only what a chart needs is written: pages of one size, rectangles filled
//! with a device colour (`DeviceGray`, `DeviceRGB` or `DeviceCMYK`, with no
//! profile attached, so the numbers reach the printer as they are), and text
//! in Courier, one of the fonts every PDF reader has. The geometry is vector,
//! so the chart has its size at any resolution. The catalogue asks the
//! reader's print dialogue for no scaling.
//!
//! Positions are given in mm in the chart's frame (x from the centre line of
//! the sheet, y from its top edge, downwards) and converted here to PDF's
//! points from the bottom left corner.

use std::fmt::Write as _;

use super::layout::Paper;

/// A colour of a print file, in one of its device colour spaces. Every
/// component is 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fill {
    /// Device grey: 0 is black, 1 is white.
    Gray(f64),
    /// Device RGB.
    Rgb([f64; 3]),
    /// Device CMYK: ink amounts.
    Cmyk([f64; 4]),
}

/// PDF units (points, 1/72 in) per mm.
const POINTS_PER_MM: f64 = 72.0 / 25.4;

/// Width of every Courier character, in units of the font size.
pub const COURIER_ADVANCE: f64 = 0.6;

/// The object numbers every file has; the pages follow.
const CATALOG: usize = 1;
const PAGE_TREE: usize = 2;
const FONT: usize = 3;
const INFO: usize = 4;
const FIRST_PAGE: usize = 5;

/// Objects per page: the page and its content stream.
const OBJECTS_PER_PAGE: usize = 2;

/// A length in points, with the precision the file is written to (a
/// thousandth of a point, a third of a micrometre).
fn points(length_mm: f64) -> String {
    let text = format!("{:.3}", length_mm * POINTS_PER_MM);
    // No negative zero in the file.
    if text.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') {
        text.trim_start_matches('-').to_owned()
    } else {
        text
    }
}

/// A colour component, 0 to 1.
fn component(value: f64) -> String {
    format!("{:.5}", value.clamp(0.0, 1.0))
}

/// Text as a PDF literal string: printable ASCII, with the delimiters
/// escaped; any other character becomes `?`.
fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('(');
    for c in text.chars() {
        match c {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            ' '..='~' => out.push(c),
            _ => out.push('?'),
        }
    }
    out.push(')');
    out
}

/// The width of a text in Courier of a given size, in the size's unit.
fn text_width(text: &str, size: f64) -> f64 {
    text.chars().count() as f64 * COURIER_ADVANCE * size
}

/// One page being drawn.
#[derive(Debug, Clone)]
pub struct Page {
    paper: Paper,
    content: String,
    fill: Option<Fill>,
}

impl Page {
    /// An empty page of a paper.
    #[must_use]
    pub const fn new(paper: Paper) -> Self {
        Self { paper, content: String::new(), fill: None }
    }

    /// Chart x (mm from the centre line) in points from the left edge.
    fn x(&self, x_mm: f64) -> String {
        points(0.5 * self.paper.width_mm + x_mm)
    }

    /// Chart y (mm from the top edge) in points from the bottom edge.
    fn y(&self, y_mm: f64) -> String {
        points(self.paper.length_mm - y_mm)
    }

    /// Sets the fill colour, if it is not the one in force.
    fn set_fill(&mut self, fill: Fill) {
        if self.fill == Some(fill) {
            return;
        }
        self.fill = Some(fill);
        // Writing to a String cannot fail.
        let _ = match fill {
            Fill::Gray(gray) => writeln!(self.content, "{} g", component(gray)),
            Fill::Rgb(rgb) => {
                let [r, g, b] = rgb.map(component);
                writeln!(self.content, "{r} {g} {b} rg")
            }
            Fill::Cmyk(cmyk) => {
                let [c, m, y, k] = cmyk.map(component);
                writeln!(self.content, "{c} {m} {y} {k} k")
            }
        };
    }

    /// Fills the rectangle whose top left corner is (`left_mm`, `top_mm`).
    pub fn rectangle(
        &mut self,
        fill: Fill,
        left_mm: f64,
        top_mm: f64,
        width_mm: f64,
        height_mm: f64,
    ) {
        self.set_fill(fill);
        let (x, y) = (self.x(left_mm), self.y(top_mm + height_mm));
        let _ = writeln!(self.content, "{x} {y} {} {} re f", points(width_mm), points(height_mm));
    }

    /// Writes a line of text in Courier `size_mm` high, starting at
    /// `left_mm` with its baseline at `baseline_mm`.
    pub fn text(&mut self, fill: Fill, left_mm: f64, baseline_mm: f64, size_mm: f64, text: &str) {
        self.set_fill(fill);
        let (x, y) = (self.x(left_mm), self.y(baseline_mm));
        let _ = writeln!(
            self.content,
            "BT /F1 {} Tf {x} {y} Td {} Tj ET",
            points(size_mm),
            literal(text)
        );
    }

    /// The same, centred on `centre_mm`.
    pub fn centred_text(
        &mut self,
        fill: Fill,
        centre_mm: f64,
        baseline_mm: f64,
        size_mm: f64,
        text: &str,
    ) {
        let left_mm = centre_mm - 0.5 * text_width(text, size_mm);
        self.text(fill, left_mm, baseline_mm, size_mm, text);
    }
}

/// The bytes of a PDF with these pages, all of the paper of the first.
/// `title` is the document's title, and `producer` the program that made it.
#[must_use]
pub fn document(title: &str, producer: &str, pages: &[Page]) -> Vec<u8> {
    let page_object = |index: usize| FIRST_PAGE + OBJECTS_PER_PAGE * index;
    let mut kids = String::new();
    for index in 0..pages.len() {
        // Writing to a String cannot fail.
        let _ = write!(kids, "{} 0 R ", page_object(index));
    }
    // The second line marks the file as binary for programs that guess.
    let mut out: Vec<u8> = b"%PDF-1.6\n%\xE2\xE3\xCF\xD3\n".to_vec();
    out.reserve(pages.iter().map(|page| page.content.len() + 512).sum::<usize>() + 1024);
    // Where each object starts, in the order of the object numbers.
    let mut offsets = Vec::with_capacity(FIRST_PAGE + OBJECTS_PER_PAGE * pages.len());
    let mut object = |out: &mut Vec<u8>, number: usize, body: &[&[u8]]| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
        for part in body {
            out.extend_from_slice(part);
        }
        out.extend_from_slice(b"\nendobj\n");
    };
    let catalog = format!(
        "<< /Type /Catalog /Pages {PAGE_TREE} 0 R /ViewerPreferences << /PrintScaling /None >> >>"
    );
    object(&mut out, CATALOG, &[catalog.as_bytes()]);
    let page_tree = format!("<< /Type /Pages /Count {} /Kids [ {kids}] >>", pages.len());
    object(&mut out, PAGE_TREE, &[page_tree.as_bytes()]);
    object(&mut out, FONT, &[b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>"]);
    let info = format!("<< /Title {} /Producer {} >>", literal(title), literal(producer));
    object(&mut out, INFO, &[info.as_bytes()]);
    for (index, page) in pages.iter().enumerate() {
        let number = page_object(index);
        let dictionary = format!(
            "<< /Type /Page /Parent {PAGE_TREE} 0 R /MediaBox [ 0 0 {} {} ] \
             /Resources << /Font << /F1 {FONT} 0 R >> >> /Contents {} 0 R >>",
            points(page.paper.width_mm),
            points(page.paper.length_mm),
            number + 1,
        );
        object(&mut out, number, &[dictionary.as_bytes()]);
        let head = format!("<< /Length {} >>\nstream\n", page.content.len());
        object(&mut out, number + 1, &[head.as_bytes(), page.content.as_bytes(), b"endstream"]);
    }

    let cross_reference = out.len();
    let object_count = offsets.len() + 1;
    // Each entry of the table is 20 bytes; object 0 heads the free list.
    let mut tail = format!("xref\n0 {object_count}\n0000000000 65535 f \n");
    for offset in offsets {
        let _ = writeln!(tail, "{offset:010} 00000 n ");
    }
    let _ = write!(
        tail,
        "trailer\n<< /Size {object_count} /Root {CATALOG} 0 R /Info {INFO} 0 R >>\nstartxref\n\
         {cross_reference}\n%%EOF\n"
    );
    out.extend_from_slice(tail.as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(pdf: &[u8]) -> String {
        String::from_utf8_lossy(pdf).into_owned()
    }

    #[test]
    fn a_rectangle_is_placed_from_the_centre_line_and_the_top() {
        // Letter: 612 x 792 points. A 10 mm square with its top left corner 80 mm left
        // of the centre line and 160 mm down the page.
        let mut page = Page::new(Paper::LETTER);
        page.rectangle(Fill::Rgb([1.0, 0.5, 0.0]), -80.0, 160.0, 10.0, 10.0);
        // x = (107.95 - 80) mm = 79.228 pt; y = (279.4 - 170) mm = 310.110 pt.
        assert_eq!(page.content, "1.00000 0.50000 0.00000 rg\n79.228 310.110 28.346 28.346 re f\n");
    }

    #[test]
    fn the_fill_is_set_once_for_a_run_of_one_colour() {
        let mut page = Page::new(Paper::A4);
        let black = Fill::Cmyk([0.0, 0.0, 0.0, 1.0]);
        page.rectangle(black, 0.0, 0.0, 1.0, 1.0);
        page.rectangle(black, 0.0, 2.0, 1.0, 1.0);
        page.rectangle(Fill::Gray(0.25), 0.0, 4.0, 1.0, 1.0);
        assert_eq!(page.content.matches(" k\n").count(), 1);
        assert_eq!(page.content.matches("0.25000 g\n").count(), 1);
        assert_eq!(page.content.matches(" re f\n").count(), 3);
    }

    #[test]
    fn text_is_escaped_and_centred() {
        let mut page = Page::new(Paper::A4);
        // Two characters of 3 mm Courier are 3.6 mm wide: centred on 0 they start at -1.8.
        page.centred_text(Fill::Gray(0.0), 0.0, 297.0, 3.0, "AB");
        page.text(Fill::Gray(0.0), -105.0, 297.0, 3.0, "a (b) \\ \u{e9}\n");
        let size = points(3.0);
        let x = points(105.0 - 1.8);
        assert_eq!(
            page.content,
            format!(
                "0.00000 g\nBT /F1 {size} Tf {x} 0.000 Td (AB) Tj ET\n\
                 BT /F1 {size} Tf 0.000 0.000 Td (a \\(b\\) \\\\ ??) Tj ET\n"
            )
        );
    }

    #[test]
    fn the_file_is_a_pdf_whose_table_points_at_its_objects() {
        let mut first = Page::new(Paper::LETTER);
        first.rectangle(Fill::Gray(0.0), 0.0, 0.0, 10.0, 10.0);
        let pdf = document("a (title)", "dtp70 test", &[first, Page::new(Paper::LETTER)]);
        let text = text_of(&pdf);
        assert!(text.starts_with("%PDF-1.6\n"));
        assert!(text.ends_with("%%EOF\n"));
        assert!(text.contains("/MediaBox [ 0 0 612.000 792.000 ]"));
        assert!(text.contains("/Count 2 /Kids [ 5 0 R 7 0 R ]"));
        assert!(text.contains("/PrintScaling /None"));
        assert!(text.contains("/Title (a \\(title\\))"));

        // startxref gives the table's offset; every entry gives its object's.
        let start: usize =
            text.rsplit("startxref\n").next().unwrap().lines().next().unwrap().parse().unwrap();
        let table = std::str::from_utf8(&pdf[start..]).unwrap();
        let mut lines = table.lines();
        assert_eq!(lines.next(), Some("xref"));
        assert_eq!(lines.next(), Some("0 9"));
        assert_eq!(lines.next(), Some("0000000000 65535 f "));
        for number in 1..=8 {
            let entry = lines.next().unwrap();
            assert_eq!(entry.len(), 19, "{entry:?}");
            let offset: usize = entry[..10].parse().unwrap();
            assert!(pdf[offset..].starts_with(format!("{number} 0 obj\n").as_bytes()), "{number}");
        }
        // A stream's length is its content's.
        let stream = pdf.windows(7).position(|w| w == b"stream\n").unwrap() + 7;
        let end = pdf.windows(9).position(|w| w == b"endstream").unwrap();
        assert!(text.contains(&format!("/Length {} >>", end - stream)));
    }
}

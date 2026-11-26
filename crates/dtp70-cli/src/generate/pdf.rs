//! The print file: a PDF of filled rectangles and short labels.
//!
//! Only what a chart needs is written: pages of a given paper, rectangles filled
//! with a device colour (`DeviceGray`, `DeviceRGB` or `DeviceCMYK`, with no
//! profile attached, so the numbers reach the printer as they are), and text
//! in Courier, one of the fonts every PDF reader has. The geometry is vector,
//! so the chart has its size at any resolution. The catalogue asks the
//! reader's print dialogue for no scaling.
//!
//! Positions are given in mm in the chart's frame (x from the centre line of
//! the sheet, y from its top edge, downwards) and converted here to PDF's
//! points from the bottom left corner.
//!
//! The file itself (objects, cross-reference table, string escaping, number
//! syntax) is written by `pdf-writer`, whose numbers are `f32`: at the size of
//! a page that resolves better than 0.0001 pt (0.04 µm).

use std::fmt;

use pdf_writer::{Content, Name, Pdf, Rect, Ref, Str, TextStr};

use super::layout::Paper;

/// A colour of a print file, in one of its device colour spaces. Every
/// component is 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Fill {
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
pub(crate) const COURIER_ADVANCE: f64 = 0.6;

/// The resource name of the one font.
const FONT_NAME: Name<'static> = Name(b"F1");

/// The object numbers every file has; the pages follow.
const CATALOG: Ref = Ref::new(1);
const PAGE_TREE: Ref = Ref::new(2);
const FONT: Ref = Ref::new(3);
const INFO: Ref = Ref::new(4);
const FIRST_PAGE: i32 = 5;

/// Objects per page: the page and its content stream.
const OBJECTS_PER_PAGE: i32 = 2;

/// A length in mm as PDF points.
#[expect(clippy::cast_possible_truncation, reason = "PDF numbers are f32 in pdf-writer")]
pub(super) fn points(length_mm: f64) -> f32 {
    (length_mm * POINTS_PER_MM) as f32
}

/// A colour component, 0 to 1.
#[expect(clippy::cast_possible_truncation, reason = "PDF numbers are f32 in pdf-writer")]
fn component(value: f64) -> f32 {
    value.clamp(0.0, 1.0) as f32
}

/// Text as Courier can show it: printable ASCII, any other character `?`.
fn printable(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c).ok().filter(|byte| matches!(byte, b' '..=b'~')).unwrap_or(b'?'))
        .collect()
}

/// The width of a text in Courier of a given size, in the size's unit.
fn text_width(text: &str, size: f64) -> f64 {
    text.chars().count() as f64 * COURIER_ADVANCE * size
}

/// One page being drawn.
pub(crate) struct Page {
    paper: Paper,
    content: Content,
    fill: Option<Fill>,
}

impl fmt::Debug for Page {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Page")
            .field("paper", &self.paper)
            .field("content_bytes", &self.content.len())
            .field("fill", &self.fill)
            .finish()
    }
}

impl Page {
    /// An empty page of a paper.
    #[must_use]
    pub(crate) fn new(paper: Paper) -> Self {
        Self { paper, content: Content::new(), fill: None }
    }

    /// Chart x (mm from the centre line) in points from the left edge.
    fn x(&self, x_mm: f64) -> f32 {
        points(0.5 * self.paper.width_mm + x_mm)
    }

    /// Chart y (mm from the top edge) in points from the bottom edge.
    fn y(&self, y_mm: f64) -> f32 {
        points(self.paper.length_mm - y_mm)
    }

    /// Sets the fill colour, if it is not the one in force.
    fn set_fill(&mut self, fill: Fill) {
        if self.fill == Some(fill) {
            return;
        }
        self.fill = Some(fill);
        match fill {
            Fill::Gray(gray) => self.content.set_fill_gray(component(gray)),
            Fill::Rgb(rgb) => {
                let [r, g, b] = rgb.map(component);
                self.content.set_fill_rgb(r, g, b)
            }
            Fill::Cmyk(cmyk) => {
                let [c, m, y, k] = cmyk.map(component);
                self.content.set_fill_cmyk(c, m, y, k)
            }
        };
    }

    /// Fills the rectangle whose top left corner is (`left_mm`, `top_mm`).
    pub(crate) fn rectangle(
        &mut self,
        fill: Fill,
        left_mm: f64,
        top_mm: f64,
        width_mm: f64,
        height_mm: f64,
    ) {
        self.set_fill(fill);
        let (x, y) = (self.x(left_mm), self.y(top_mm + height_mm));
        self.content.rect(x, y, points(width_mm), points(height_mm)).fill_nonzero();
    }

    /// Writes a line of text in Courier `size_mm` high, starting at
    /// `left_mm` with its baseline at `baseline_mm`.
    pub(crate) fn text(
        &mut self,
        fill: Fill,
        left_mm: f64,
        baseline_mm: f64,
        size_mm: f64,
        text: &str,
    ) {
        self.set_fill(fill);
        let (x, y) = (self.x(left_mm), self.y(baseline_mm));
        self.content
            .begin_text()
            .set_font(FONT_NAME, points(size_mm))
            .next_line(x, y)
            .show(Str(&printable(text)))
            .end_text();
    }

    /// The same, centred on `centre_mm`.
    pub(crate) fn centred_text(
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

/// The bytes of a PDF with these pages, in order, each with the media box of
/// its own paper (a chart's pages are all of one paper). `title` is the
/// document's title, and `producer` the program that made it.
#[must_use]
pub(crate) fn document(title: &str, producer: &str, pages: &[Page]) -> Vec<u8> {
    // A chart has a few sheets (at most MAX_PASSES passes), far from i32::MAX objects.
    let count = i32::try_from(pages.len()).unwrap_or(i32::MAX);
    let page_refs = (0..count).map(|index| Ref::new(FIRST_PAGE + OBJECTS_PER_PAGE * index));
    let mut pdf = Pdf::new();
    pdf.set_version(1, 6);
    pdf.catalog(CATALOG)
        .pages(PAGE_TREE)
        .viewer_preferences()
        .pair(Name(b"PrintScaling"), Name(b"None"));
    pdf.pages(PAGE_TREE).kids(page_refs.clone()).count(count);
    pdf.type1_font(FONT).base_font(Name(b"Courier"));
    pdf.document_info(INFO).title(TextStr(title)).producer(TextStr(producer));
    for (page, id) in pages.iter().zip(page_refs) {
        let contents = Ref::new(id.get() + 1);
        let media_box =
            Rect::new(0.0, 0.0, points(page.paper.width_mm), points(page.paper.length_mm));
        // The dictionary is written out when it is dropped, at the end of the statement.
        pdf.page(id)
            .parent(PAGE_TREE)
            .media_box(media_box)
            .contents(contents)
            .resources()
            .fonts()
            .pair(FONT_NAME, FONT);
        pdf.stream(contents, page.content.as_bytes());
    }
    pdf.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(pdf: &[u8]) -> String {
        String::from_utf8_lossy(pdf).into_owned()
    }

    fn content_of(page: &Page) -> String {
        text_of(page.content.as_bytes())
    }

    #[test]
    fn a_rectangle_is_placed_from_the_centre_line_and_the_top() {
        // Letter: 612 x 792 points. A 10 mm square with its top left corner 80 mm left
        // of the centre line and 160 mm down the page.
        let mut page = Page::new(Paper::LETTER);
        page.rectangle(Fill::Rgb([1.0, 0.5, 0.0]), -80.0, 160.0, 10.0, 10.0);
        // x = (107.95 - 80) mm = 79.228 pt; y = (279.4 - 170) mm = 310.110 pt.
        assert_eq!(content_of(&page), "1 0.5 0 rg\n79.22835 310.11023 28.346457 28.346457 re\nf");
    }

    #[test]
    fn the_fill_is_set_once_for_a_run_of_one_colour() {
        let mut page = Page::new(Paper::A4);
        let black = Fill::Cmyk([0.0, 0.0, 0.0, 1.0]);
        page.rectangle(black, 0.0, 0.0, 1.0, 1.0);
        page.rectangle(black, 0.0, 2.0, 1.0, 1.0);
        page.rectangle(Fill::Gray(0.25), 0.0, 4.0, 1.0, 1.0);
        let content = content_of(&page);
        assert_eq!(content.matches(" k\n").count(), 1);
        assert_eq!(content.matches("0.25 g\n").count(), 1);
        assert_eq!(content.matches(" re\nf").count(), 3);
    }

    #[test]
    fn text_is_escaped_and_centred() {
        let mut page = Page::new(Paper::A4);
        // Two characters of 3 mm Courier are 3.6 mm wide: centred on 0 they start at -1.8.
        page.centred_text(Fill::Gray(0.0), 0.0, 297.0, 3.0, "AB");
        page.text(Fill::Gray(0.0), -105.0, 297.0, 3.0, "a (b \\ \u{e9}\n");
        let size = points(3.0);
        let x = points(105.0 - 1.8);
        assert_eq!(
            content_of(&page),
            format!(
                "0 g\nBT\n/F1 {size} Tf\n{x} 0 Td\n(AB) Tj\nET\n\
                 BT\n/F1 {size} Tf\n0 0 Td\n(a \\(b \\\\ ??) Tj\nET"
            )
        );
    }

    #[test]
    fn the_file_is_a_pdf_of_the_pages() {
        let mut first = Page::new(Paper::LETTER);
        first.rectangle(Fill::Gray(0.0), 0.0, 0.0, 10.0, 10.0);
        let pdf = document("a (title", "dtp70 test", &[first, Page::new(Paper::LETTER)]);
        let text = text_of(&pdf);
        assert!(text.starts_with("%PDF-1.6\n"));
        assert!(text.ends_with("%%EOF"));
        assert!(text.contains("/MediaBox [0 0 612 792]"));
        assert!(text.contains("/Kids [5 0 R 7 0 R]"));
        assert!(text.contains("/Count 2"));
        assert!(text.contains("/PrintScaling /None"));
        assert!(text.contains("/BaseFont /Courier"));
        assert!(text.contains("/Title (a \\(title)"));
        assert!(text.contains("\nxref\n0 9\n"));
    }
}

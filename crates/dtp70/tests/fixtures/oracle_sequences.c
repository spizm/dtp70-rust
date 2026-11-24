/*
 * Generates oracle-sequences.txt: what the specification's driver core sends
 * in the scenarios off the happy path that tests/device_sequences.rs runs on
 * the simulated instrument. Each scenario runs the C core
 * (../dtp70/driver/dtp70_*.c, through dtp70_core.h as test_core.c drives it)
 * against the specification's mock (../dtp70/driver/test/dtp70_mock.c) in a
 * fresh session: the Letter sheet at carriage X 21.2 mm, Y 1.4 mm unless the
 * scenario says otherwise, the dark reference 0.8 %, the mock clock. The
 * output has one section per step of a scenario: a line "## name: what;
 * returned: status" and then the mock's sequence lines of that step
 * (commands numbered from the session start, '*' = stream, host waits, and
 * the core's phase markers as '#' lines). Nothing here talks to a device.
 * From the repository root, with ../dtp70 checked out:
 *
 *   cc -std=gnu99 -w -I../dtp70/driver -I../dtp70/driver/test \
 *      crates/dtp70/tests/fixtures/oracle_sequences.c -o /tmp/oracle_sequences -lm
 *   /tmp/oracle_sequences > crates/dtp70/tests/fixtures/oracle-sequences.txt
 */
#include "dtp70_mock.h"
#include "dtp70_wire.c"
#include "dtp70_command.c"
#include "dtp70_spectral.c"
#include "dtp70_session.c"
#include "dtp70_calibration.c"
#include "dtp70_align.c"
#include "dtp70_scan.c"
#include "dtp70_core.c"
#include "dtp70_mock.c"

// The first sequence line not yet printed
static int section_start = 0;

// Warnings and errors of the core to stderr; nothing else is logged
static void core_log(void *context, dtp70_log_kind kind, int level, const char *format,
                     va_list args) {
	if (kind == DTP70_LOG_WARNING || kind == DTP70_LOG_ERROR) {
		fprintf(stderr, "core %s: ", kind == DTP70_LOG_WARNING ? "warning" : "error");
		vfprintf(stderr, format, args);
	}
}

// A fresh mock (the sheet at xo, yo), the dark reference 0.8 %, a session started and
// initialised; the sequence starts with it
static dtp70_core *open_core(double xo, double yo) {
	clear_sent();
	section_start = 0;
	mock_reset(xo, yo);
	md.dark_refl = 0.008;
	dtp70_host host = {.log = core_log};
	mock_fill_host(&host);
	dtp70_core *p = dtp70_core_new(&host);
	if (p == NULL || dtp70_core_check_allow_list(p) != DTP70_STATUS_OK ||
	    dtp70_core_open_session(p) != DTP70_STATUS_OK ||
	    dtp70_core_init_instrument(p) != DTP70_STATUS_OK) {
		fprintf(stderr, "core open failed\n");
		exit(2);
	}
	return p;
}

// Puts chart_to_read on the mock's sheet, placed at xo, yo, not rotated
static void print_chart(double xo, double yo) {
	md.ch = chart_to_read;
	mock_place(xo, yo, 0.0);
}

// chart_to_read's grid as the application passes it (x from the sheet's centre line)
static dtp70_chart_grid grid_to_read(void) {
	return (dtp70_chart_grid){
		.passes = chart_to_read.cols,
		.steps = chart_to_read.rows,
		.patch_count = chart_to_read.patch_count,
		.origin_x_mm = chart_to_read.left_x_mm + chart_to_read.pitch_x_mm / 2.0 - md.sheet_w / 2.0,
		.origin_y_mm = chart_to_read.top_y_mm + chart_to_read.pitch_y_mm / 2.0,
		.pass_x_mm = chart_to_read.pitch_x_mm,
		.step_y_mm = chart_to_read.pitch_y_mm,
	};
}

static dtp70_status keep_patches(void *context, double (*reflectance)[DTP70_CHANNEL_COUNT],
                                 int rows, int cols) {
	return DTP70_STATUS_OK;
}

// The sequence lines from start on, under a section line
static void section(const char *name, const char *what, dtp70_status rv) {
	printf("## %s: %s; returned: ", name, what);
	if (rv == DTP70_STATUS_OK) {
		printf("OK\n");
	} else {
		printf("0x%x (%s)\n", dtp70_status_code(rv), dtp70_error_message(dtp70_status_code(rv)));
	}
	for (int i = section_start; i < nseq; i++) {
		printf("%s\n", seql[i]);
	}
	section_start = nseq;
}

// The session's start up to the page: not printed
static void skip_to_here(void) {
	section_start = nseq;
}

static dtp70_status read_chart(dtp70_core *p) {
	dtp70_chart_grid grid = grid_to_read();
	return dtp70_core_read_chart(p, &grid, keep_patches, NULL);
}

// Called once between the next hold and its read, if set
static void (*before_read)(void) = NULL;

// Hold, read and clear one page, each step its own section
static void page(dtp70_core *p, const char *name) {
	char what[100];
	dtp70_status rv = dtp70_core_hold_sheet(p);
	snprintf(what, sizeof(what), "%s.hold", name);
	section(what, "dtp70_core_hold_sheet", rv);
	if (before_read != NULL) {
		before_read();
		before_read = NULL;
	}
	rv = read_chart(p);
	snprintf(what, sizeof(what), "%s.read", name);
	section(what, "dtp70_core_read_chart", rv);
	rv = dtp70_core_clear_sheet(p);
	snprintf(what, sizeof(what), "%s.clear", name);
	section(what, "dtp70_core_clear_sheet", rv);
}

static void close_core(dtp70_core *p, const char *name) {
	char what[100];
	dtp70_core_close_session(p);
	snprintf(what, sizeof(what), "%s.close", name);
	section(what, "dtp70_core_close_session", DTP70_STATUS_OK);
	dtp70_core_delete(p);
}

// The next stream with a header (the calibration's first CS) reports 50.5 C; MT then
// reads 49 C, then 47 C
static void hot_lamp(void) {
	md.hot_streams = 1;
	md.nmtq = 2;
	md.mtq[0] = 784;
	md.mtq[1] = 752;
}

int main(void) {
	dtp70_core *p;

	// 1. A row rescan: the readings over column 5 (chart x 51 to 59 mm, -19 to -11 mm
	// from the centre line) lost in every MS at HS 550 or more
	p = open_core(21.2, 1.4);
	md.gap_lo = chart_to_read.left_x_mm + 5 * 10.0 + 1.0;
	md.gap_hi = chart_to_read.left_x_mm + 6 * 10.0 - 1.0;
	md.gap_min_hs = 550;
	skip_to_here();
	page(p, "rescan");
	close_core(p, "rescan");

	// 2. A shortened run-up: 18 columns centred on a Letter sheet (bars from -100 to
	// 100 mm)
	p = open_core(21.2, 1.4);
	letter(&chart_to_read);
	chart_to_read.cols = 18;
	chart_to_read.patch_count = 18 * 6;
	chart_to_read.left_x_mm = (215.9 - 180.0) / 2.0;
	print_chart(21.2, 1.4);
	skip_to_here();
	page(p, "wide");
	close_core(p, "wide");

	// 3. The lamp goes off (event 5 behind the reply) after the third MS
	p = open_core(21.2, 1.4);
	md.ev_after_ms = 3;
	md.ev_token = 5;
	skip_to_here();
	page(p, "lamp-off");
	close_core(p, "lamp-off");

	// 4. A read that fails mid-page: the paper slips 4 mm after the second MS (the row
	// offset limit is 3.3 mm); then the clear, and the next page
	p = open_core(21.2, 1.4);
	md.slip_at_ms = 2;
	md.slip_mm = 4.0;
	skip_to_here();
	page(p, "slip");
	md.slip_mm = 0.0;
	mock_place(21.2, 1.4, 0.0); // The next sheet where the first was put
	page(p, "slip-next");
	close_core(p, "slip");

	// 4b. A stream that ends with status 0x14 halfway through the third MS
	p = open_core(21.2, 1.4);
	md.fail_ms_at = 3;
	skip_to_here();
	page(p, "stream-abort");
	md.fail_ms_at = 0;
	page(p, "stream-abort-next");
	close_core(p, "stream-abort");

	// 5. Mid-page calibration updates on a long page: an A4 sheet as printtarg -i 70 lays
	// it out, 17 x 25 patches of 10 mm, the grid top at 32 mm, at X 24.15 mm
	p = open_core(24.15, 1.4);
	md.sheet_w = 210.0;
	md.sheet_l = 297.0;
	chart_to_read = (dtp70_chart){
		.cols = 17,
		.rows = 25,
		.patch_count = 17 * 25,
		.pitch_x_mm = 10.0,
		.pitch_y_mm = 10.0,
		.left_x_mm = (210.0 - 170.0) / 2.0,
		.top_y_mm = 32.0,
	};
	print_chart(24.15, 1.4);
	skip_to_here();
	page(p, "a4");
	close_core(p, "a4");

	// 6. The second page of a session (the first is letter-sequence.txt's)
	p = open_core(21.2, 1.4);
	skip_to_here();
	page(p, "first");
	page(p, "second");
	close_core(p, "second");

	// Further scenarios off the happy path
	// 7. No top edge at the first 3 positions of the left mark: the scan is repeated
	// 5 mm to either side
	p = open_core(21.2, 1.4);
	md.as_blank = 3;
	skip_to_here();
	page(p, "edge-retry");
	close_core(p, "edge-retry");

	// 8. A button press (event 3 behind the reply) after the second MS: the read stops
	p = open_core(21.2, 1.4);
	md.ev_after_ms = 2;
	md.ev_token = 3;
	skip_to_here();
	page(p, "button-press");
	close_core(p, "button-press");

	// 9. A stream header above 50 C: the cool-down, then the read goes on
	p = open_core(21.2, 1.4);
	skip_to_here();
	before_read = hot_lamp;
	page(p, "cool-down");
	close_core(p, "cool-down");

	// 10. Rescans off, a 14 mm hole in the fourth MS (chart x 79 to 93 mm, 9 to 23 mm
	// from the centre line): the read fails at the end with the readings skipped
	p = open_core(21.2, 1.4);
	dtp70_core_set_rescan_rows(p, false);
	md.gap_lo = chart_to_read.left_x_mm + 79.0;
	md.gap_hi = chart_to_read.left_x_mm + 93.0;
	md.gap_ms = 4;
	skip_to_here();
	page(p, "skipped");
	close_core(p, "skipped");
	return 0;
}

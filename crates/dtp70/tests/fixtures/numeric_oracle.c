/*
 * Generates numeric-oracle.txt: the C driver's calibration, conversion and
 * patch cut run on the streams saved from the unit (the cal-*.bin, drift-cold-*.bin
 * and frame-0[56].log fixtures), every value printed exactly with %a, so that
 * the Rust tests can compare f64 bits. Nothing here talks to a device: it reads
 * the fixture files and computes.
 *
 * What it runs is what ../dtp70/driver/test/test_dtp70.c runs on the same files:
 * test_real() for the Letter calibration sheet (cal2 as the full calibration,
 * cal3 as an update after the rows, the six rows cut with the driver's cut_row()
 * at chart x = carriage x - 20.95 mm, HS 200 at SR 100), and analyze_drift()
 * (driver/test/run.sh --drift drift-cold) for the drift reads. The factory
 * constants come from frame-05.log and frame-06.log as test_dtp70.c load_consts()
 * reads them. It also prints the patch windows of find_patch_windows() for a list
 * of row geometries, found by bisection on the C function itself (the smallest
 * sample x inside a window and the largest, so lo and hi are exact).
 *
 * The driver sources are #included, as in mock_replay.c, to reach their static
 * functions. -ffp-contract=off: clang contracts a * b + c into one fused
 * multiply-add by default on arm64, which the C source does not write and Rust
 * never does; the driver's numerics as written round every operation. From the
 * repository root, with ../dtp70 checked out:
 *
 *   cc -std=gnu99 -w -O2 -ffp-contract=off -I../dtp70/driver \
 *      crates/dtp70/tests/fixtures/numeric_oracle.c -o /tmp/numeric_oracle -lm
 *   /tmp/numeric_oracle crates/dtp70/tests/fixtures \
 *      > crates/dtp70/tests/fixtures/numeric-oracle.txt
 *
 * Output: lines "name value value ...", values %a (doubles) or %d (integers);
 * lines starting with # are comments.
 */
#include "dtp70_wire.c"
#include "dtp70_command.c"
#include "dtp70_spectral.c"
#include "dtp70_session.c"
#include "dtp70_calibration.c"
#include "dtp70_align.c"
#include "dtp70_scan.c"
#include "dtp70_core.c"

#define SFX (8198 / 32768.0)
#define SFY (3459 / 32768.0)

static const char *root;

static void fail(const char *what) {
	fprintf(stderr, "numeric_oracle: %s\n", what);
	exit(1);
}

static void put(const char *name, const double *values, int count) {
	printf("%s", name);
	for (int i = 0; i < count; i++) {
		printf(" %a", values[i]);
	}
	printf("\n");
}

static void put1(const char *name, double value) {
	put(name, &value, 1);
}

static void puti(const char *name, const int *values, int count) {
	printf("%s", name);
	for (int i = 0; i < count; i++) {
		printf(" %d", values[i]);
	}
	printf("\n");
}

// test_dtp70.c load(): one saved file's records, headers marked, lamp timer unwrapped
static void load(const char *file, dtp70_lamp_timer *timer, dtp70_raw_record **records,
                 int *count) {
	char path[1024];
	snprintf(path, sizeof(path), "%s/%s", root, file);
	FILE *fp = fopen(path, "rb");
	if (fp == NULL) {
		fail(path);
	}
	fseek(fp, 0, SEEK_END);
	long length = ftell(fp);
	fseek(fp, 0, SEEK_SET);
	unsigned char *buffer = malloc(length);
	if (fread(buffer, 1, length, fp) != (size_t)length) {
		fail(path);
	}
	fclose(fp);
	if (dtp70_parse_records(buffer, (int)length, records, count) != DTP70_OK) {
		fail(path);
	}
	free(buffer);
	for (int k = 0; k < *count; k++) {
		(*records)[k].is_header = ((*records)[k].side_sensor == 0);
	}
	unwrap_lamp_timer(timer, *records, *count);
}

/*
 * test_dtp70.c load_consts(): FS, LW, the GC cross-talk matrix and UR from the
 * logged replies; the raw words are kept too.
 */
static int fs_raw[16], lw_raw[16], ct_raw[256];
static unsigned int ur_raw[2];

static void load_consts(dtp70_calibration_constants *constants, double *uv_reference_ratio) {
	char lcmd[3] = "";
	int lpar = -1, nfs = 0, nlw = 0;
	static char line[1 << 16];
	for (int f = 5; f <= 6; f++) {
		char path[1024];
		snprintf(path, sizeof(path), "%s/frame-%02d.log", root, f);
		FILE *fp = fopen(path, "r");
		if (fp == NULL) {
			fail(path);
		}
		while (fgets(line, (int)sizeof(line), fp) != NULL) {
			unsigned char b[2048];
			int nb = 0, v;
			char *s = line + 3;
			if (strncmp(line, "-> ", 3) != 0 && strncmp(line, "<- ", 3) != 0) {
				continue;
			}
			while (nb < (int)sizeof(b) && sscanf(s, "%2x", &v) == 1 &&
			       (s[2] == ' ' || s[2] == '\n' || s[2] == '\r' || s[2] == '\0')) {
				b[nb++] = (unsigned char)v;
				s += 3;
				if (s[-1] != ' ') {
					break;
				}
			}
			if (line[0] == '-' && nb >= 8) {
				int plen = (int)dtp70_get_u32(b + 1);
				lcmd[0] = b[5];
				lcmd[1] = b[6];
				lcmd[2] = 0;
				lpar = plen == 2   ? (int)dtp70_get_u16(b + 7)
				       : plen == 1 ? b[7]
				       : plen == 0 ? -1
				                   : -2;
			} else if (line[0] == '<' && nb >= 6 && b[0] == 0x02 && b[5] == 0) {
				int size = (int)dtp70_get_u32(b + 1);
				unsigned char *pl = b + 6;
				if (nb < 6 + size) {
					continue;
				}
				if (!strcmp(lcmd, "FS") && size == 4 && lpar >= 400) {
					fs_raw[(lpar - 400) / 20] = (int)dtp70_get_u32(pl);
					constants->fs_nm[(lpar - 400) / 20] = dtp70_get_u32(pl) / 100.0;
					nfs |= 1 << ((lpar - 400) / 20);
				} else if (!strcmp(lcmd, "LW") && size == 4 && lpar >= 400) {
					lw_raw[(lpar - 400) / 20] = dtp70_get_i32(pl);
					constants->plaque_reflectance[(lpar - 400) / 20] = dtp70_get_i32(pl) / 1e8;
					nlw |= 1 << ((lpar - 400) / 20);
				} else if (!strcmp(lcmd, "UR") && size == 4 && (lpar == 0 || lpar == 1)) {
					ur_raw[lpar] = dtp70_get_u32(pl);
					uv_reference_ratio[lpar] = dtp70_get_u32(pl) / 1e7;
				} else if (!strcmp(lcmd, "GC") && size >= 0x500) {
					for (int i = 0; i < 16; i++) {
						for (int j = 0; j < 16; j++) {
							ct_raw[i * 16 + j] = dtp70_get_i32(pl + 0x100 + 4 * (i * 16 + j));
							constants->cross_talk[i][j] =
								dtp70_get_i32(pl + 0x100 + 4 * (i * 16 + j)) / 1e7;
						}
					}
					constants->cross_talk_loaded = true;
				}
			}
		}
		fclose(fp);
	}
	constants->fs_nm_loaded = nfs == 0xffff;
	constants->plaque_reflectance_loaded = nlw == 0xffff;
	if (!(constants->fs_nm_loaded && constants->plaque_reflectance_loaded &&
	      constants->cross_talk_loaded)) {
		fail("factory constants not found in frame-05.log, frame-06.log");
	}
}

static void put_average(const char *prefix, const dtp70_scan_average *average) {
	char name[256];
	snprintf(name, sizeof(name), "%s.counts", prefix);
	put(name, average->counts, 16);
	snprintf(name, sizeof(name), "%s.side_sensor", prefix);
	put1(name, average->side_sensor);
	snprintf(name, sizeof(name), "%s.lamp_time", prefix);
	put1(name, average->lamp_time_5ms);
}

static void put_reflectance(const char *prefix, int index, const dtp70_core *p,
                            const dtp70_raw_record *record) {
	char name[256];
	double out[16];
	dtp70_compute_compensated_reflectance(&p->calibration_constants, &p->scan_calibration, record,
	                                      out);
	snprintf(name, sizeof(name), "%s.%d", prefix, index);
	put(name, out, 16);
}

/*
 * The calibration state of test_real() / analyze_drift(): the lamp-off dark F,
 * the lamp-on dark BR and the two whites W0 and W1, all raw means; prints the
 * whites dark subtracted, q, LC, and checks the dark reference and the UV filter
 * as the full calibration does.
 */
static void calibrate(const char *prefix, dtp70_core *p, const double *lamp_off_dark,
                      const dtp70_scan_average *dark, dtp70_scan_average white0,
                      dtp70_scan_average white1, bool on_side_sensor,
                      const dtp70_raw_record *dark_records, int dark_count,
                      const double *uv_reference_ratio) {
	char name[256];
	memset(&p->scan_calibration, 0, sizeof(p->scan_calibration));
	for (int c = 0; c < 16; c++) {
		p->scan_calibration.dark_offsets[0].dark_offset[c] =
			p->scan_calibration.dark_offsets[1].dark_offset[c] = lamp_off_dark[c];
		p->scan_calibration.dark_offsets[0].dark_reference_raw[c] =
			p->scan_calibration.dark_offsets[1].dark_reference_raw[c] = dark->counts[c];
		white0.counts[c] -= lamp_off_dark[c];
		white1.counts[c] -= lamp_off_dark[c];
	}
	p->scan_calibration.lamp_whites[0] = white0;
	p->scan_calibration.lamp_whites[1] = white1;
	p->scan_calibration.lamp_white_count = 2;
	p->scan_calibration.lamp_model_on_side_sensor = on_side_sensor;
	const double q = dtp70_update_lamp_compensation(&p->scan_calibration);
	if (dtp70_compute_plaque_channel_reference(&p->calibration_constants,
	                                           p->scan_calibration.plaque_channel_reference) !=
	    DTP70_OK) {
		fail("acw");
	}
	snprintf(name, sizeof(name), "%s.white0.counts", prefix);
	put(name, white0.counts, 16);
	snprintf(name, sizeof(name), "%s.white1.counts", prefix);
	put(name, white1.counts, 16);
	snprintf(name, sizeof(name), "%s.q", prefix);
	put1(name, q);
	snprintf(name, sizeof(name), "%s.lc", prefix);
	put(name, p->scan_calibration.lamp_compensation, 16);
	snprintf(name, sizeof(name), "%s.acw", prefix);
	put(name, p->scan_calibration.plaque_channel_reference, 16);

	memcpy(p->scan_calibration.dark_reference_records, dark_records,
	       dark_count * sizeof(dtp70_raw_record));
	p->scan_calibration.dark_reference_record_count = dark_count;
	double max_percent;
	int band;
	(void)dtp70_evaluate_dark_reference(&p->calibration_constants, &p->scan_calibration,
	                                    &max_percent, &band);
	snprintf(name, sizeof(name), "%s.dark_reference.max_percent", prefix);
	put1(name, max_percent);
	snprintf(name, sizeof(name), "%s.dark_reference.band", prefix);
	puti(name, &band, 1);

	double ratio;
	const int index = dtp70_evaluate_uv_filter(white0.counts, uv_reference_ratio[0],
	                                           uv_reference_ratio[1], &ratio);
	snprintf(name, sizeof(name), "%s.uv.ratio", prefix);
	put1(name, ratio);
	snprintf(name, sizeof(name), "%s.uv.index", prefix);
	puti(name, &index, 1);
}

static void letter(dtp70_core *p, const double *uv_reference_ratio) {
	dtp70_lamp_timer timer;
	memset(&timer, 0, sizeof(timer));
	dtp70_raw_record *b, *d2, *w2, *row[6], *d3, *w3;
	int nb, nd2, nw2, nrow[6], nd3, nw3;
	load("cal-B-row.bin", &timer, &b, &nb);
	load("cal-cal2-dark.bin", &timer, &d2, &nd2);
	load("cal-cal2-white.bin", &timer, &w2, &nw2);
	for (int r = 0; r < 6; r++) {
		char name[64];
		snprintf(name, sizeof(name), "cal-C-row%d.bin", r);
		load(name, &timer, &row[r], &nrow[r]);
	}
	load("cal-cal3-dark.bin", &timer, &d3, &nd3);
	load("cal-cal3-white.bin", &timer, &w3, &nw3);
	puti("letter.unexpected_restarts", &timer.unexpected_restarts, 1);

	// test_real(): F the dark stream's header (its dark offsets), BR the cal2 dark
	double lamp_off_dark[16];
	dtp70_scan_average dark, white2, white3;
	for (int c = 0; c < 16; c++) {
		lamp_off_dark[c] = d2[0].counts[c];
	}
	dtp70_average_scan(d2, nd2, &dark);
	dtp70_average_scan(w2, nw2, &white2);
	dtp70_average_scan(w3, nw3, &white3);
	put("letter.F.counts", lamp_off_dark, 16);
	put_average("letter.BR", &dark);
	put_average("letter.W2", &white2);
	put_average("letter.W3", &white3);
	calibrate("letter", p, lamp_off_dark, &dark, white2, white3,
	          5.0 * white3.lamp_time_5ms < 40000.0, d2, nd2, uv_reference_ratio);

	// Every sample of row 0, and the first, middle and last of the others
	for (int r = 0; r < 6; r++) {
		char prefix[64];
		snprintf(prefix, sizeof(prefix), "letter.row%d.sample", r);
		for (int i = 1; i < nrow[r]; i++) {
			if (r == 0 || i == 1 || i == nrow[r] / 2 || i == nrow[r] - 1) {
				put_reflectance(prefix, i - 1, p, &row[r][i]);
			}
		}
	}

	// test_dtp70.c vendor_cut(): the six rows cut by cut_row()
	dtp70_set_mapping(&p->mapping, -20.95, 0.0, 0.0);
	const double reading_step_mm = SFX * 200 / 100.0;
	for (int r = 0; r < 6; r++) {
		double patches[14][16];
		int used[14], trimmed[14];
		char name[64];
		if (cut_row(p, row[r], nrow[r], reading_step_mm, patches, used, trimmed) != DTP70_OK) {
			fail("cut_row");
		}
		for (int col = 0; col < 14; col++) {
			snprintf(name, sizeof(name), "letter.row%d.patch.%d", r, col);
			put(name, patches[col], 16);
		}
		snprintf(name, sizeof(name), "letter.row%d.used", r);
		puti(name, used, 14);
		snprintf(name, sizeof(name), "letter.row%d.trimmed", r);
		puti(name, trimmed, 14);
	}

	// Row 0's chart x, windows and weights, as cut_row() finds them
	const int count = nrow[0] - 1;
	double *x_mm = calloc(count, sizeof(double)), *weights = calloc(count, sizeof(double));
	int begin[14], end[14];
	for (int i = 0; i < count; i++) {
		double y_mm;
		dtp70_instrument_to_chart(&p->mapping, (double)row[0][i + 1].x, (double)row[0][i + 1].y,
		                          &x_mm[i], &y_mm);
	}
	put("letter.row0.x", x_mm, count);
	find_patch_windows(p->chart.left_x_mm, p->chart.pitch_x_mm, p->chart.cols, reading_step_mm,
	                   p->tolerances.patch_exclusion, p->forward_offset_mm, x_mm, count, begin, end,
	                   weights);
	puti("letter.row0.run_begin", begin, 14);
	puti("letter.row0.run_end", end, 14);
	for (int col = 0; col < 14; col++) {
		char name[64];
		snprintf(name, sizeof(name), "letter.row0.weights.%d", col);
		put(name, weights + begin[col], end[col] - begin[col]);
	}
	free(x_mm);
	free(weights);
}

static void drift(dtp70_core *p, const double *uv_reference_ratio) {
	dtp70_lamp_timer timer;
	memset(&timer, 0, sizeof(timer));
	dtp70_raw_record *f, *br, *w0, *w1;
	int nf, nbr, nw0, nw1;
	load("drift-cold-F.bin", &timer, &f, &nf);
	timer.new_epoch_pending = true; // LM 01: the lamp timer restarts
	load("drift-cold-BR.bin", &timer, &br, &nbr);
	load("drift-cold-W0.bin", &timer, &w0, &nw0);
	load("drift-cold-W1.bin", &timer, &w1, &nw1);
	dtp70_scan_average lamp_off, dark, white0, white1;
	dtp70_average_scan(f, nf, &lamp_off);
	dtp70_average_scan(br, nbr, &dark);
	dtp70_average_scan(w0, nw0, &white0);
	dtp70_average_scan(w1, nw1, &white1);
	put_average("drift.F", &lamp_off);
	put_average("drift.BR", &dark);
	put_average("drift.W0", &white0);
	put_average("drift.W1", &white1);
	calibrate("drift", p, lamp_off.counts, &dark, white0, white1, true, br, nbr,
	          uv_reference_ratio);

	// analyze_drift(): each scan's mean 560 nm over the middle 80 % of its X range
	const int scans[] = {0, 1, 28};
	for (int s = 0; s < 3; s++) {
		char file[64], prefix[64];
		dtp70_raw_record *scan;
		int nscan;
		snprintf(file, sizeof(file), "drift-cold-scan-%02d.bin", scans[s]);
		load(file, &timer, &scan, &nscan);
		double hi = scan[nscan > 1 ? 1 : 0].x;
		double lo = hi;
		for (int i = 1; i < nscan; i++) {
			lo = scan[i].x < lo ? scan[i].x : lo;
			hi = scan[i].x > hi ? scan[i].x : hi;
		}
		double sum = 0.0;
		int n = 0;
		for (int i = 1; i < nscan; i++) {
			if (scan[i].is_header || scan[i].x < lo + (hi - lo) / 10 ||
			    scan[i].x > hi - (hi - lo) / 10) {
				continue;
			}
			double out[16];
			dtp70_compute_compensated_reflectance(&p->calibration_constants,
			                                      &p->scan_calibration, &scan[i], out);
			sum += out[DTP70_CHANNEL_560_NM];
			n++;
		}
		sum /= n;
		snprintf(prefix, sizeof(prefix), "drift.scan%02d.middle_mean_560", scans[s]);
		put1(prefix, sum);
		snprintf(prefix, sizeof(prefix), "drift.scan%02d.sample", scans[s]);
		for (int i = 1; i < nscan; i++) {
			if (s == 0 || i == 1 || i == nscan / 2 || i == nscan - 1) {
				put_reflectance(prefix, i - 1, p, &scan[i]);
			}
		}
		free(scan);
	}
}

// ------------------------------------------------------------
// The windows of find_patch_windows(), found on the function itself

// Doubles in order as integers, and back
static int64_t ordered(double x) {
	int64_t i;
	memcpy(&i, &x, sizeof(i));
	return i < 0 ? INT64_MIN - i : i;
}

static double unordered(int64_t i) {
	double x;
	if (i < 0) {
		i = INT64_MIN - i;
	}
	memcpy(&x, &i, sizeof(x));
	return x;
}

typedef struct {
	int columns;
	double grid_left_mm, pitch_mm, reading_step_mm, patch_exclusion_mm, forward_offset_mm;
	double phase_mm; // The generated row's first sample, past the left bar's centre
} geometry;

// Whether find_patch_windows() puts a sample at x in column col's run
static bool inside(const geometry *g, int col, bool forward, double x) {
	double xs[2] = {x, 1e9}, weights[2];
	int begin[64], end[64];
	find_patch_windows(g->grid_left_mm, g->pitch_mm, g->columns, g->reading_step_mm,
	                   g->patch_exclusion_mm, g->forward_offset_mm, xs, forward ? 2 : 1, begin,
	                   end, weights);
	return begin[col] == 0 && end[col] == 1;
}

// The boundary between out (not inside) and in (inside): the last x not inside
// below a window, or the first x not inside above it
static double boundary(const geometry *g, int col, bool forward, double out, double in) {
	int64_t a = ordered(out), b = ordered(in);
	if (inside(g, col, forward, out) || !inside(g, col, forward, in)) {
		fail("window bisection start");
	}
	while (a + 1 != b && a - 1 != b) {
		const int64_t middle = (a & b) + ((a ^ b) >> 1); // floor((a + b) / 2), no overflow
		if (inside(g, col, forward, unordered(middle))) {
			b = middle;
		} else {
			a = middle;
		}
	}
	return unordered(a);
}

// The generated row of the Rust test: from the left bar's centre plus the phase,
// a reading every step, up to the right bar's centre
static int generated_positions(const geometry *g, double *x_mm, int capacity) {
	const double start_mm = g->grid_left_mm - g->pitch_mm / 2.0 + g->phase_mm;
	const double end_mm = g->grid_left_mm + (g->columns + 0.5) * g->pitch_mm;
	int count = 0;
	for (double x = start_mm; x < end_mm; x += g->reading_step_mm) {
		if (count == capacity) {
			fail("too many positions");
		}
		x_mm[count++] = x;
	}
	return count;
}

static void put_windows(int index, const geometry *g) {
	char name[128];
	const double values[] = {g->columns,          g->grid_left_mm,       g->pitch_mm,
	                         g->reading_step_mm, g->patch_exclusion_mm, g->forward_offset_mm,
	                         g->phase_mm};
	snprintf(name, sizeof(name), "windows.%d.geometry", index);
	put(name, values, 7);
	for (int direction = 0; direction < 2; direction++) {
		const bool forward = direction == 0;
		const char *which = forward ? "forward" : "backward";
		const double shift = forward ? g->forward_offset_mm : 0.0;
		double lo[64], hi[64];
		for (int col = 0; col < g->columns; col++) {
			// The patch's left edge, centre and right edge, shifted: lo and hi lie
			// between the edges and the centre
			const double left = g->grid_left_mm + col * g->pitch_mm + shift;
			const double centre = left + g->pitch_mm / 2.0;
			lo[col] = boundary(g, col, forward, left, centre);
			hi[col] = boundary(g, col, forward, left + g->pitch_mm, centre);
		}
		snprintf(name, sizeof(name), "windows.%d.%s.lo", index, which);
		put(name, lo, g->columns);
		snprintf(name, sizeof(name), "windows.%d.%s.hi", index, which);
		put(name, hi, g->columns);

		// The generated row in this direction: each column's run and the weights of
		// its first and last sample
		static double x_mm[8192], weights[8192];
		int begin[64], end[64];
		const int count = generated_positions(g, x_mm, 8192);
		if (!forward) {
			for (int i = 0; i < count / 2; i++) {
				const double swap = x_mm[i];
				x_mm[i] = x_mm[count - 1 - i];
				x_mm[count - 1 - i] = swap;
			}
		}
		find_patch_windows(g->grid_left_mm, g->pitch_mm, g->columns, g->reading_step_mm,
		                   g->patch_exclusion_mm, g->forward_offset_mm, x_mm, count, begin, end,
		                   weights);
		double first[64], last[64];
		for (int col = 0; col < g->columns; col++) {
			first[col] = begin[col] < end[col] ? weights[begin[col]] : 0.0;
			last[col] = begin[col] < end[col] ? weights[end[col] - 1] : 0.0;
		}
		snprintf(name, sizeof(name), "windows.%d.%s.samples", index, which);
		puti(name, &count, 1);
		snprintf(name, sizeof(name), "windows.%d.%s.run_begin", index, which);
		puti(name, begin, g->columns);
		snprintf(name, sizeof(name), "windows.%d.%s.run_end", index, which);
		puti(name, end, g->columns);
		snprintf(name, sizeof(name), "windows.%d.%s.first_weight", index, which);
		put(name, first, g->columns);
		snprintf(name, sizeof(name), "windows.%d.%s.last_weight", index, which);
		put(name, last, g->columns);
	}
}

// xorshift64*, as the Rust test's Rng
static uint64_t rng_state = 0x5DEECE66DULL;

static uint64_t rng_next(void) {
	rng_state ^= rng_state >> 12;
	rng_state ^= rng_state << 25;
	rng_state ^= rng_state >> 27;
	return rng_state * 0x2545F4914F6CDD1DULL;
}

static double rng_range(double lo, double hi) {
	return lo + (hi - lo) * ((double)(rng_next() >> 11) / (double)(1ULL << 53));
}

static void windows(void) {
	int index = 0;
	// The Letter sheet as the rows above were cut, and at the read's own HS 599 with
	// a forward offset; the hand-made row of the Rust cut tests
	const geometry fixed[] = {
		{14, 215.9 / 2.0 - 70.0, 10.0, SFX * 200 / 100.0, 0.0, 0.0, 0.1},
		{14, -70.0, 10.0, SFX * 599 / 100.0, 0.0, 0.3, 0.7},
		{1, 0.0, 10.0, 1.0, 0.0, 2.0, 0.25},
	};
	for (int i = 0; i < 3; i++) {
		put_windows(index++, &fixed[i]);
	}
	// Generated: 1 to 20 columns, pitch 6 to 20 mm, step 0.3 to 1.6 mm, exclusion 0
	// to 1 mm, forward offset -1 to 1 mm, the phase within a step
	for (int i = 0; i < 45; i++) {
		geometry g;
		g.columns = 1 + (int)(rng_next() % 20);
		g.pitch_mm = rng_range(6.0, 20.0);
		g.reading_step_mm = rng_range(0.3, 1.6);
		g.grid_left_mm = rng_range(-110.0, -20.0);
		g.patch_exclusion_mm = rng_range(0.0, 1.0);
		g.forward_offset_mm = rng_range(-1.0, 1.0);
		g.phase_mm = rng_range(0.0, g.reading_step_mm);
		put_windows(index++, &g);
	}
	puti("windows.count", &index, 1);
}

int main(int argc, char **argv) {
	if (argc != 2) {
		fail("usage: numeric_oracle fixtures_directory");
	}
	root = argv[1];
	printf("# The C driver's numerics on the saved streams, from numeric_oracle.c\n");

	dtp70_core *p = calloc(1, sizeof(dtp70_core));
	double uv_reference_ratio[2];
	load_consts(&p->calibration_constants, uv_reference_ratio);
	p->calibration_constants.mm_per_tick_loaded = true;
	p->calibration_constants.mm_per_tick[0] = SFX;
	p->calibration_constants.mm_per_tick[1] = SFY;
	p->mapping.mm_per_tick[0] = SFX;
	p->mapping.mm_per_tick[1] = SFY;
	p->tolerances.patch_exclusion = 0.0;
	p->forward_offset_mm = 0.0;
	p->chart = (dtp70_chart){
		.cols = 14,
		.rows = 6,
		.patch_count = 84,
		.pitch_x_mm = 10.0,
		.pitch_y_mm = 10.0,
		.left_x_mm = 215.9 / 2.0 - 70.0,
		.top_y_mm = 160.0,
	};

	puti("constants.fs_raw", fs_raw, 16);
	puti("constants.lw_raw", lw_raw, 16);
	puti("constants.ct_raw", ct_raw, 256);
	const int ur[2] = {(int)ur_raw[0], (int)ur_raw[1]};
	puti("constants.ur_raw", ur, 2);
	put("constants.fs", p->calibration_constants.fs_nm, 16);
	put("constants.lw", p->calibration_constants.plaque_reflectance, 16);
	put("constants.ct", &p->calibration_constants.cross_talk[0][0], 256);
	put("constants.ur", uv_reference_ratio, 2);

	letter(p, uv_reference_ratio);
	drift(p, uv_reference_ratio);
	windows();
	return 0;
}

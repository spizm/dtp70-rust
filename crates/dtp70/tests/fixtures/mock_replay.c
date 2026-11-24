/*
 * Generates letter-mock-replay.txt: the reference read's commands
 * (letter-sequence.txt) replayed against the specification's mock
 * (../dtp70/driver/test/dtp70_mock.c), one line per command with the mock
 * clock after it and two FNV-1a 64 hashes of everything the mock sent back
 * except event 6: of the text " id/status/payload-hex" per frame, and of the
 * same text with word 17 (the lamp timer) of every 40-byte record zeroed.
 * The mock is set up as for the reference read: the Letter sheet at carriage
 * X 21.2 mm, Y 1.4 mm, the dark reference 0.8 %. Nothing here talks to a
 * device. From the repository root, with ../dtp70 checked out:
 *
 *   cc -std=gnu99 -w -I../dtp70/driver -I../dtp70/driver/test \
 *      crates/dtp70/tests/fixtures/mock_replay.c -o /tmp/mock_replay -lm
 *   /tmp/mock_replay crates/dtp70/tests/fixtures/letter-sequence.txt \
 *      > crates/dtp70/tests/fixtures/letter-mock-replay.txt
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

static uint64_t fnv(const char *text) {
	uint64_t hash = 0xcbf29ce484222325ULL;
	for (; *text; text++) {
		hash = (hash ^ (unsigned char)*text) * 0x100000001b3ULL;
	}
	return hash;
}

static char text[1 << 22], masked[1 << 22];

int main(int argc, char **argv) {
	FILE *in = fopen(argv[1], "r");
	char line[512];
	const char *bytes[] = {"VI", "SN", "UR", "GG", "IS", "LM", "LP", "ML", NULL};
	mock_reset(21.2, 1.4);
	md.dark_refl = 0.008;
	while (fgets(line, sizeof line, in) != NULL && strstr(line, "later pages") == NULL) {
		unsigned int ms;
		int number, offset, count = 0, length, written, error;
		char cmd[3];
		long value[4];
		if (sscanf(line, " (wait %u ms)", &ms) == 1) {
			mock_sleep(NULL, ms);
			continue;
		}
		if (line[0] == '#' || sscanf(line, " %d %2s%n", &number, cmd, &offset) != 2) {
			continue;
		}
		char *p = line + offset;
		int stream = strchr(p, '*') != NULL;
		while (count < 4) {
			char *end;
			long x = strtol(p, &end, 10);
			if (end == p) {
				break;
			}
			value[count++] = x;
			p = end;
		}
		unsigned char frame[32], *par = frame + 7;
		int plen = 0, one = 0;
		for (int i = 0; bytes[i] != NULL; i++) {
			one |= strcmp(cmd, bytes[i]) == 0;
		}
		if (count == 0) {
		} else if (!strcmp(cmd, "MH") || !strcmp(cmd, "MS")) {
			dtp70_put_i32(par, (int32_t)value[0]);
			dtp70_put_i32(par + 4, (int32_t)value[1]);
			plen = 8;
		} else if (!strcmp(cmd, "AS")) {
			dtp70_put_u16(par, (uint16_t)value[0]);
			dtp70_put_u16(par + 2, (uint16_t)value[1]);
			par[4] = (unsigned char)value[2];
			par[5] = (unsigned char)value[3];
			plen = 6;
		} else if (!strcmp(cmd, "GC")) {
			dtp70_put_u16(par, (uint16_t)value[0]);
			dtp70_put_u16(par + 2, (uint16_t)value[1]);
			plen = 4;
		} else if (one) {
			par[0] = (unsigned char)value[0];
			plen = 1;
		} else {
			dtp70_put_u16(par, (uint16_t)value[0]);
			plen = 2;
		}
		frame[0] = stream ? 6 : 2;
		dtp70_put_u32(frame + 1, (uint32_t)plen);
		frame[5] = (unsigned char)cmd[0];
		frame[6] = (unsigned char)cmd[1];
		frame[7 + plen] = 0x0d;
		length = 8 + plen;
		m_write(NULL, 1, frame, length, &written, 1.0, &error);
		char *t = text, *m = masked;
		for (int pos = dpos; pos < dlen;) {
			int size = (int)dtp70_get_u32(dstream + pos + 1), status = dstream[pos + 5];
			unsigned char *payload = dstream + pos + 6;
			if (!(status == 0x7f && size == 1 && payload[0] == 6)) {
				t += sprintf(t, " %02x/%02x/", dstream[pos], status);
				m += sprintf(m, " %02x/%02x/", dstream[pos], status);
				for (int k = 0; k < size; k++) {
					t += sprintf(t, "%02x", payload[k]);
					m += sprintf(m, "%02x", size == 40 && (k == 34 || k == 35) ? 0 : payload[k]);
				}
			}
			pos += 6 + size;
		}
		*t = *m = '\0';
		printf("%d %s %.0f %016llx %016llx\n", number, cmd, md.msec * 1000.0,
		       (unsigned long long)fnv(text), (unsigned long long)fnv(masked));
		dlen = dpos = 0;
	}
	return 0;
}

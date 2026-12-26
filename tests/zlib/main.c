/* What zlib is for: compressing, decompressing, streams, dictionaries, broken data and .gz files. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "zlib.h"

#define N 200000
static unsigned char data[N], packed[2 * N], back[N + 1];

/* Text with repeats, then runs, then noise. */
static void fill(void) {
    static const char *words[] = {"vibe ", "compiler ", "the ", "of ", "zlib ", "deflate ", "tokens ", "and\n"};
    unsigned x = 12345, i = 0;
    while (i < N / 2) {
        const char *w;
        x = x * 1103515245u + 12345u;
        for (w = words[(x >> 16) & 7]; *w && i < N / 2; w++) data[i++] = (unsigned char)*w;
    }
    for (; i < N * 3 / 4; i++) data[i] = (unsigned char)(i / 1000);
    for (; i < N; i++) {
        x = x * 1103515245u + 12345u;
        data[i] = (unsigned char)(x >> 16);
    }
}

/* Compresses and decompresses in pieces; prints the size and checksum of the compressed data. */
static void trip(const char *name, int level, int bits, int mem, int strategy, unsigned in, unsigned out, int flush, const char *dict) {
    z_stream z;
    int r, step = 0;
    uLong size;
    memset(&z, 0, sizeof z);
    r = deflateInit2(&z, level, Z_DEFLATED, bits, mem, strategy);
    if (dict && r == Z_OK) r = deflateSetDictionary(&z, (const Bytef *)dict, (uInt)strlen(dict));
    z.next_in = data;
    z.next_out = packed;
    while (r == Z_OK) {
        uLong left = (uLong)(data + N - z.next_in);
        z.avail_in = left < in ? (uInt)left : in;
        z.avail_out = out;
        r = deflate(&z, left <= in ? Z_FINISH : step++ % 5 == 4 ? flush : Z_NO_FLUSH);
        if (r == Z_BUF_ERROR) r = Z_OK;
    }
    size = z.total_out;
    printf("%s: %d %lu %08lx", name, r, size, crc32(0, packed, (uInt)size));
    printf(" %d", deflateEnd(&z));

    memset(&z, 0, sizeof z);
    memset(back, 0, sizeof back);
    r = inflateInit2(&z, bits > 15 ? bits + 16 : bits);
    if (dict && bits < 0) r = inflateSetDictionary(&z, (const Bytef *)dict, (uInt)strlen(dict));
    z.next_in = packed;
    z.next_out = back;
    while (r == Z_OK) {
        uLong left = size - z.total_in, room = sizeof back - z.total_out;
        z.avail_in = left < in ? (uInt)left : in;
        z.avail_out = room < out ? (uInt)room : out;
        r = inflate(&z, Z_NO_FLUSH);
        if (r == Z_NEED_DICT && dict) r = inflateSetDictionary(&z, (const Bytef *)dict, (uInt)strlen(dict));
        if (r == Z_BUF_ERROR && left) r = Z_OK;
    }
    printf(" | %d %lu %s", r, z.total_out, z.total_out == N && !memcmp(data, back, N) ? "same" : "DIFFERENT");
    printf(" %d\n", inflateEnd(&z));
}

static void broken(void) {
    uLongf n = sizeof packed, m;
    int i, count[8] = {0};
    compress2(packed, &n, data, 5000, 9);
    for (i = 0; i < (int)n; i++) {
        int r;
        packed[i] ^= 0x55;
        m = N;
        r = uncompress(back, &m, packed, n);
        count[-r & 7]++;
        packed[i] ^= 0x55;
    }
    printf("broken:");
    for (i = 0; i < 8; i++) printf(" %d", count[i]);
    m = 100;
    printf(" | short %d", uncompress(back, &m, packed, n));
    m = N;
    printf(" cut %d", uncompress(back, &m, packed, n / 2));
    m = N;
    i = uncompress(back, &m, packed, n);
    printf(" whole %d %lu\n", i, m);
}

static void messages(void) {
    static const unsigned char bad[][8] = {
        {0x78, 0x9c, 0x07}, {0x78, 0x9c, 0x01, 1, 0, 1, 0}, {0x79, 0x9c}, {0x77, 0x85}, {0x78, 0x9c, 0xfd, 0xff, 0xff}, {0x78, 0x9c, 0x63, 0x00, 0x42, 0x00}};
    unsigned i;
    for (i = 0; i < sizeof bad / sizeof *bad; i++) {
        z_stream z;
        int r;
        memset(&z, 0, sizeof z);
        inflateInit(&z);
        z.next_in = (Bytef *)bad[i];
        z.avail_in = 8;
        z.next_out = back;
        z.avail_out = N;
        r = inflate(&z, Z_FINISH);
        printf("bad %u: %d %s\n", i, r, z.msg ? z.msg : "-");
        inflateEnd(&z);
    }
    printf("errors: %s, %s, %s\n", zError(Z_DATA_ERROR), zError(Z_MEM_ERROR), zError(Z_STREAM_ERROR));
}

static void show(const char *what, long n) {
    printf(" %s %ld", what, n);
}

static void files(void) {
    char line[100];
    int i, c;
    gzFile f = gzopen("/tmp/test.gz", "wb6");
    if (!f) {
        printf("no file\n");
        return;
    }
    printf("gz:");
    show("write", gzwrite(f, data, 50000));
    show("puts", gzputs(f, "\nhello from vcc\n"));
    show("printf", gzprintf(f, "%d %s %x\n", 42, "vibes", 255));
    show("putc", gzputc(f, '!'));
    show("seek", (long)gzseek(f, 1000, SEEK_CUR));
    show("close", gzclose(f));

    f = gzopen("/tmp/test.gz", "rb");
    memset(back, 0, sizeof back);
    printf("\ngz:");
    show("read", gzread(f, back, 50000));
    show("same", !memcmp(back, data, 50000));
    for (i = 0; i < 3; i++) printf(" [%.20s]", gzgets(f, line, sizeof line) ? strtok(line, "\n") ? line : "" : "none");
    show("getc", gzgetc(f));
    show("ungetc", gzungetc('?', f));
    show("getc", gzgetc(f));
    show("tell", (long)gztell(f));
    show("read", gzread(f, back, 5000));
    show("eof", gzeof(f));
    show("rewind", gzrewind(f));
    show("seek", (long)gzseek(f, 30000, SEEK_SET));
    show("same", gzgetc(f) == data[30000]);
    show("close", gzclose(f));

    f = gzopen("/tmp/test.gz", "ab");
    gzputs(f, "more");
    gzclose(f);
    f = gzopen("/tmp/test.gz", "rb");
    for (c = 0; (i = gzread(f, back, 777)) > 0; c += i) {}
    printf("\ngz:");
    show("all", c);
    show("last", back[c % 777 - 1]);
    show("close", gzclose(f));
    printf("\n");
}

int main(void) {
    uLong a, b;
    int i;
    char name[20];
    fill();
    printf("%d %08lx %08lx\n", strcmp(zlibVersion(), ZLIB_VERSION), crc32(0, data, N), adler32(1, data, N));
    a = crc32(0, data, 777);
    b = crc32(0, data + 777, N - 777);
    printf("%08lx", crc32_combine(a, b, N - 777));
    a = adler32(1, data, 777);
    b = adler32(1, data + 777, N - 777);
    printf(" %08lx %08lx %08lx %lu\n", adler32_combine(a, b, N - 777), crc32(0, data + 3, 13), adler32(1, data + 1, 5), compressBound(N));
    for (i = 0; i <= 9; i++) {
        sprintf(name, "level %d", i);
        trip(name, i, 15, 8, Z_DEFAULT_STRATEGY, N, 2 * N, Z_NO_FLUSH, 0);
    }
    trip("filtered", 6, 15, 8, Z_FILTERED, 5000, 3000, Z_NO_FLUSH, 0);
    trip("huffman", 6, 15, 8, Z_HUFFMAN_ONLY, 5000, 3000, Z_NO_FLUSH, 0);
    trip("rle", 6, 15, 8, Z_RLE, 5000, 3000, Z_NO_FLUSH, 0);
    trip("fixed", 6, 15, 8, Z_FIXED, 5000, 3000, Z_NO_FLUSH, 0);
    trip("small", 9, 9, 1, Z_DEFAULT_STRATEGY, 100, 17, Z_NO_FLUSH, 0);
    trip("sync", 6, 12, 5, Z_DEFAULT_STRATEGY, 3000, 5000, Z_SYNC_FLUSH, 0);
    trip("full", 2, 15, 9, Z_DEFAULT_STRATEGY, 3000, 5000, Z_FULL_FLUSH, 0);
    trip("partial", 5, 15, 8, Z_DEFAULT_STRATEGY, 3000, 5000, Z_PARTIAL_FLUSH, 0);
    trip("raw", 6, -15, 8, Z_DEFAULT_STRATEGY, 7000, 1000, Z_NO_FLUSH, 0);
    trip("gzip", 6, 31, 8, Z_DEFAULT_STRATEGY, 7000, 1000, Z_NO_FLUSH, 0);
    trip("dictionary", 6, 15, 8, Z_DEFAULT_STRATEGY, 7000, 1000, Z_NO_FLUSH, "vibe compiler tokens deflate");
    trip("raw dictionary", 1, -12, 8, Z_DEFAULT_STRATEGY, 7000, 1000, Z_NO_FLUSH, "vibe compiler tokens deflate");
    broken();
    messages();
    files();
    return 0;
}

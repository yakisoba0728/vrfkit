/* Minimal LocalFileReplay 7 with a NetworkDemo 19 header and no data chunks.
 * This caller runs without arguments in the build directory on both hosts. */
#ifndef VRFKIT_TEST_SYNTHETIC_H
#define VRFKIT_TEST_SYNTHETIC_H

#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

#ifdef _WIN32
#include <process.h>
#else
#include <unistd.h>
#endif

static void write_le(FILE *file, uint32_t value, unsigned width) {
    for (unsigned i = 0; i < width; ++i) {
        assert(fputc((int)(value & 255u), file) != EOF);
        value >>= 8;
    }
}

static void write_words(FILE *file, const uint32_t *words, size_t bytes) {
    for (size_t i = 0; i < bytes / sizeof(*words); ++i) {
        write_le(file, words[i], 4);
    }
}

static void write_preamble(FILE *file) {
    const char label[] = "Synthetic";
    const char branch[] = "++Ares-Core+release-12.10";
    const uint32_t info[] = {
        0x43f4efdd, 7, 1, /* magic, format, one local version */
        0x95a4f03e, 0x7e0b49e4, 0xba43d356, 0x94ff87d9, 7,
        60000, 19, 0, (uint32_t)sizeof(label)
    };
    const uint32_t rest[] = {0, 42, 0, 0, 0, 0}; /* live, ticks, codecs, key length */
    const uint32_t network[] = {
        0x2cf5a13d, 19, 0, 0, 32, 0, /* magic, versions, checksum, protocols */
        0, 0, 0, 0 /* empty GUID */
    };
    const uint32_t settings[] = {
        0, 1001, 1002, 1003, /* extension length and package versions */
        0, 10, 0, /* levels, flags, game data */
        0, 0, 0, 0, 0 /* rates, limits and empty platform */
    };
    const size_t payload = sizeof(network) + 6 + 4 + 4 + sizeof(branch) + sizeof(settings) + 2;

    write_words(file, info, sizeof(info));
    assert(fwrite(label, 1, sizeof(label), file) == sizeof(label));
    write_words(file, rest, sizeof(rest));
    write_le(file, 0, 4); /* header chunk */
    write_le(file, (uint32_t)payload, 4);
    write_words(file, network, sizeof(network));
    write_le(file, 12, 2);
    write_le(file, 10, 2);
    write_le(file, 1, 2);
    write_le(file, 123456, 4);
    write_le(file, (uint32_t)sizeof(branch), 4);
    assert(fwrite(branch, 1, sizeof(branch), file) == sizeof(branch));
    write_words(file, settings, sizeof(settings));
    write_le(file, 0, 2); /* build configuration and target */
}

/* Exclusive creation keeps unrelated files intact, even after an interrupted run. */
static void create_input(char *path, size_t capacity, bool valid) {
#ifdef _WIN32
    const int pid = _getpid();
#else
    const int pid = (int)getpid();
#endif
    const int n = snprintf(path, capacity, "ffi-smoke-%d.dat", pid);
    FILE *file = NULL;
    assert(n > 0 && (size_t)n < capacity);
#ifdef _MSC_VER
    assert(fopen_s(&file, path, "wbx") == 0);
#else
    file = fopen(path, "wbx");
#endif
    assert(file != NULL);
    if (valid) {
        write_preamble(file);
    } else {
        write_le(file, 0, 4);
    }
    assert(fclose(file) == 0);
}

#endif

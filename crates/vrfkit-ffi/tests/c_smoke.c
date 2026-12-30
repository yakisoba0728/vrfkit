/* Build this same translation unit as C11 and C++17. */
#include "vrfkit.h"
#ifdef NDEBUG
#undef NDEBUG
#endif
#include <assert.h>
#include <string.h>
#include "synthetic.h"

#ifdef __cplusplus
#define ABI_ASSERT static_assert
#else
#define ABI_ASSERT _Static_assert
#endif

ABI_ASSERT(sizeof(VrfkitStatus) == 4, "status width");
ABI_ASSERT(sizeof(bool) == 1 && sizeof(uint16_t) == 2, "option widths");
ABI_ASSERT(offsetof(VrfkitBuffer, ptr) == 0, "pointer first");
ABI_ASSERT(offsetof(VrfkitBuffer, len) == sizeof(uint8_t *), "native length second");
ABI_ASSERT(sizeof(VrfkitBuffer) == sizeof(uint8_t *) + sizeof(size_t), "buffer size");

static uint8_t marker;
static const VrfkitBuffer dirty = {&marker, 31};

static void failure(VrfkitStatus actual, VrfkitStatus expected, VrfkitBuffer *out) {
    assert(actual == expected);
    assert(out->ptr == NULL && out->len == 0);
    vrfkit_buffer_free(*out);
    *out = dirty;
}

static void check_messages(void) {
    static const char *const messages[] = {
        "ok", "null pointer", "invalid UTF-8", "invalid sample rate",
        "input error", "replay processing failed", "serialization failed", "internal panic"
    };
    assert(vrfkit_abi_version() == VRFKIT_ABI_VERSION && VRFKIT_ABI_VERSION == 1);
    for (VrfkitStatus i = 0; i < 8; ++i) {
        assert(strcmp(vrfkit_status_message(i), messages[i]) == 0);
    }
    assert(strcmp(vrfkit_status_message(8), "unknown status") == 0);
    assert(strcmp(vrfkit_status_message(UINT32_MAX), "unknown status") == 0);
}

static void check_ownership(void) {
    VrfkitBuffer empty = {NULL, 5};
    vrfkit_buffer_free(empty);
    empty.ptr = &marker;
    empty.len = 0;
    vrfkit_buffer_free(empty);
    assert(vrfkit_version(NULL) == VRFKIT_STATUS_NULL_POINTER);

    /* No initialization is required. Keep a result live across other calls. */
    VrfkitBuffer first;
    assert(vrfkit_version(&first) == VRFKIT_STATUS_OK);
    assert(first.ptr && first.len && memchr(first.ptr, '.', first.len));
    assert(memchr(first.ptr, 0, first.len) == NULL);
    for (int i = 0; i < 32; ++i) {
        VrfkitBuffer next = dirty;
        assert(vrfkit_version(&next) == VRFKIT_STATUS_OK);
        assert(next.ptr && next.ptr != first.ptr && next.len == first.len);
        assert(memcmp(first.ptr, next.ptr, first.len) == 0);
        vrfkit_buffer_free(next);
    }
    vrfkit_buffer_free(first);
}

static void check_paths(const char *path, VrfkitStatus expected) {
    VrfkitBuffer out = dirty;
    assert(vrfkit_inspect_path(path, true, NULL) == VRFKIT_STATUS_NULL_POINTER);
    assert(vrfkit_validate_path(path, NULL) == VRFKIT_STATUS_NULL_POINTER);
    assert(vrfkit_gameplay_path(path, NULL) == VRFKIT_STATUS_NULL_POINTER);
    assert(vrfkit_vrfview_path(path, 1001, true, NULL) == VRFKIT_STATUS_NULL_POINTER);
    failure(vrfkit_inspect_path(path, false, &out), expected, &out);
    failure(vrfkit_validate_path(path, &out), expected, &out);
    failure(vrfkit_gameplay_path(path, &out), expected, &out);
    failure(vrfkit_vrfview_path(path, 12, true, &out), expected, &out);
}

static void check_rates(void) {
    const char bad[] = {(char)0xff, 0};
    VrfkitBuffer out = dirty;
    check_paths(NULL, VRFKIT_STATUS_NULL_POINTER);
    check_paths(bad, VRFKIT_STATUS_INVALID_UTF8);
    check_paths("", VRFKIT_STATUS_IO);
    failure(vrfkit_vrfview_path(NULL, 1001, true, &out), VRFKIT_STATUS_NULL_POINTER, &out);
    failure(vrfkit_vrfview_path(bad, 1001, false, &out), VRFKIT_STATUS_INVALID_UTF8, &out);
    failure(vrfkit_vrfview_path("", 0, false, &out), VRFKIT_STATUS_IO, &out);
    failure(vrfkit_vrfview_path("", 1, true, &out), VRFKIT_STATUS_IO, &out);
    failure(vrfkit_vrfview_path("", 1000, true, &out), VRFKIT_STATUS_IO, &out);
    failure(vrfkit_vrfview_path("", 1001, false, &out), VRFKIT_STATUS_INVALID_RATE, &out);
    failure(vrfkit_vrfview_path("", UINT16_MAX, true, &out), VRFKIT_STATUS_INVALID_RATE, &out);
}

/* Search only within the owned range. The JSON has no C terminator. */
static bool contains(const VrfkitBuffer *doc, const char *token) {
    size_t n = strlen(token);
    assert(doc->ptr && doc->len >= 2 && !memchr(doc->ptr, 0, doc->len));
    assert(doc->ptr[0] == '{' && doc->ptr[doc->len - 1] == '}');
    for (size_t i = 0; n <= doc->len - i; ++i) {
        if (memcmp(doc->ptr + i, token, n) == 0) {
            return true;
        }
    }
    return false;
}

static void check_reports(void) {
    char path[64];
    create_input(path, sizeof(path), false);
    check_paths(path, VRFKIT_STATUS_REPLAY);
    assert(remove(path) == 0);

    create_input(path, sizeof(path), true);
    VrfkitBuffer full, redacted, report, game, empty = dirty;
    assert(vrfkit_inspect_path(path, false, &full) == VRFKIT_STATUS_OK);
    assert(vrfkit_inspect_path(path, true, &redacted) == VRFKIT_STATUS_OK);
    assert(vrfkit_validate_path(path, &report) == VRFKIT_STATUS_OK);
    assert(vrfkit_gameplay_path(path, &game) == VRFKIT_STATUS_OK);
    failure(vrfkit_vrfview_path(path, 12, false, &empty), VRFKIT_STATUS_REPLAY, &empty);
    assert(remove(path) == 0);
    assert(contains(&game, "\"block_verdict\":\"no_content_blocks\""));
    assert(contains(&game, "\"players\":[]"));
    assert(contains(&game, "\"rounds\":[]"));
    assert(contains(&game, "\"deaths\":[]"));
    assert(!contains(&game, "Synthetic"));
    vrfkit_buffer_free(game);
    assert(contains(&full, "\"friendly_name\":\"Synthetic\""));
    assert(contains(&full, "\"timestamp_ticks\":42"));
    assert(contains(&full, "\"branch\":\"++Ares-Core+release-12.10\""));
    assert(contains(&redacted, "\"friendly_name\":null"));
    assert(contains(&redacted, "\"timestamp_ticks\":null"));
    assert(contains(&redacted, "\"branch\":null"));
    assert(!contains(&redacted, "Synthetic"));
    assert(contains(&report, "\"block_verdict\":\"no_content_blocks\""));
    assert(contains(&report, "\"decode_errors\":0"));
    assert(contains(&report, "\"partial_rows\":0"));
    vrfkit_buffer_free(redacted);
    vrfkit_buffer_free(report);
    vrfkit_buffer_free(full);
}

/* Supply a replay with a known roster and motion for the positive viewer path. */
static void check_projection(const char *path) {
    VrfkitBuffer game, plain, gzip;
    assert(vrfkit_gameplay_path(path, &game) == VRFKIT_STATUS_OK);
    assert(vrfkit_vrfview_path(path, 12, false, &plain) == VRFKIT_STATUS_OK);
    assert(vrfkit_vrfview_path(path, 12, true, &gzip) == VRFKIT_STATUS_OK);
    assert(contains(&game, "\"player_state\":"));
    assert(contains(&game, "\"awarded_rounds\":"));
    assert(!contains(&game, "\"coverage\":"));
    assert(contains(&plain, "\"format\":\"vrfview\""));
    assert(contains(&plain, "\"sampleHz\":12"));
    assert(contains(&plain, "\"redacted\":true"));
    assert(gzip.ptr && gzip.len >= 18);
    assert(gzip.ptr[0] == 0x1f && gzip.ptr[1] == 0x8b && gzip.ptr[2] == 8);
    /* The gzip member includes a single LF after the compact document. */
    const uint8_t *size = gzip.ptr + gzip.len - 4;
    uint32_t uncompressed = (uint32_t)size[0] | (uint32_t)size[1] << 8 |
                            (uint32_t)size[2] << 16 | (uint32_t)size[3] << 24;
    assert(uncompressed == (uint32_t)(plain.len + 1));
    vrfkit_buffer_free(plain);
    vrfkit_buffer_free(gzip);
    vrfkit_buffer_free(game);
}

int main(int argc, char **argv) {
    assert(argc == 1 || argc == 2);
    check_messages();
    check_ownership();
    check_rates();
    check_reports();
    if (argc == 2) check_projection(argv[1]);
    return 0;
}

#ifndef VRFKIT_H
#define VRFKIT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define VRFKIT_ABI_VERSION 1u

typedef uint32_t VrfkitStatus;
#define VRFKIT_STATUS_OK             0u
#define VRFKIT_STATUS_NULL_POINTER   1u
#define VRFKIT_STATUS_INVALID_UTF8   2u
#define VRFKIT_STATUS_INVALID_RATE   3u
#define VRFKIT_STATUS_IO             4u
#define VRFKIT_STATUS_REPLAY         5u
#define VRFKIT_STATUS_SERIALIZATION  6u
#define VRFKIT_STATUS_INTERNAL_PANIC 7u

typedef struct VrfkitBuffer {
    uint8_t *ptr;
    size_t len;
} VrfkitBuffer;

uint32_t vrfkit_abi_version(void);

/* Static NUL-terminated ASCII. Never modify or free. Unknown codes are valid. */
const char *vrfkit_status_message(VrfkitStatus code);

/*
 * Calls are synchronous. Supply a writable, aligned, exclusive output slot
 * with no outstanding allocation. Each call overwrites it without reading it.
 * On failure a non-NULL output is set to {NULL, 0}. On success read exactly
 * len bytes (no trailing NUL) and call vrfkit_buffer_free once before reuse.
 *
 * Paths are NUL-terminated UTF-8 strings. Keep each path readable, immutable
 * and disjoint from out throughout the call. Keep the replay file unchanged.
 * NULL arguments return VRFKIT_STATUS_NULL_POINTER. Invalid non-NULL pointers
 * are undefined behavior. Pass C bool values (0 or 1) for both flags.
 */

/* UTF-8 package version. */
VrfkitStatus vrfkit_version(VrfkitBuffer *out);

/* UTF-8 JSON. Redaction replaces the friendly name, timestamp and branch
 * with null. Without redaction the result may identify a match. */
VrfkitStatus vrfkit_inspect_path(const char *path_utf8, bool redact_identifiers,
                                VrfkitBuffer *out);

/* UTF-8 JSON. OK means a report was produced. Check block_verdict for
 * "passed", "failed", "no_content_blocks" or "unknown". Main stream only. */
VrfkitStatus vrfkit_validate_path(const char *path_utf8, VrfkitBuffer *out);

/* UTF-8 JSON. Players, played rounds and deaths use replay-local references. */
VrfkitStatus vrfkit_gameplay_path(const char *path_utf8, VrfkitBuffer *out);

/* vrfview v1 JSON or binary gzip. Use 0 for all distinct timestamps or
 * 1 through 1000 Hz for sampling. The reader default is 12 Hz. */
VrfkitStatus vrfkit_vrfview_path(const char *path_utf8, uint16_t sample_hz,
                                bool gzip, VrfkitBuffer *out);

/* NULL ptr or zero len is a no-op. Otherwise pass the original pair from
 * this library instance by value. Double-free, use after free, concurrent
 * access during free and freeing a modified pair are undefined behavior.
 * The caller's copy is unchanged. Never use the host allocator to free it. */
void vrfkit_buffer_free(VrfkitBuffer buf);

#ifdef __cplusplus
}
#endif
#endif

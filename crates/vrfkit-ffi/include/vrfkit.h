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
#define VRFKIT_STATUS_OK              0u
#define VRFKIT_STATUS_NULL_POINTER    1u
#define VRFKIT_STATUS_INVALID_UTF8    2u
#define VRFKIT_STATUS_INVALID_RATE    3u
#define VRFKIT_STATUS_IO              4u
#define VRFKIT_STATUS_REPLAY          5u
#define VRFKIT_STATUS_SERIALIZATION   6u
#define VRFKIT_STATUS_INTERNAL_PANIC  7u

typedef struct VrfkitBuffer {
    uint8_t *ptr;
    size_t len;
} VrfkitBuffer;

uint32_t vrfkit_abi_version(void);

/* Borrowed, NUL-terminated ASCII for every code, including unknown codes.
 * Do not modify or free. Valid while the library remains loaded. */
const char *vrfkit_status_message(VrfkitStatus code);

/*
 * Calls complete synchronously. Provide an aligned, writable, exclusive
 * output slot with no live allocation. Its previous contents are ignored.
 * On failure a valid slot contains {NULL, 0}. On success use exactly len
 * bytes, with no added NUL, then free the buffer before reusing the slot.
 *
 * Keep the NUL-terminated UTF-8 path readable, unchanged and separate from
 * out until return. Keep the file stable. NULL path or out returns
 * VRFKIT_STATUS_NULL_POINTER. Invalid non-NULL pointers cause undefined
 * behavior. Supply bool flags with values false (0) or true (1).
 */

/* UTF-8 version of this package. */
VrfkitStatus vrfkit_version(VrfkitBuffer *out);

/* Metadata JSON. Redaction sets friendly_name, timestamp_ticks and branch
 * to null. Unredacted values can identify the replay. */
VrfkitStatus vrfkit_inspect_path(const char *path_utf8, bool redact_identifiers,
                                VrfkitBuffer *out);

/* Main-stream JSON. OK indicates report availability. Check block_verdict
 * for "passed", "failed", "no_content_blocks" or "unknown". */
VrfkitStatus vrfkit_validate_path(const char *path_utf8, VrfkitBuffer *out);

/* Gameplay JSON uses replay-local player references. */
VrfkitStatus vrfkit_gameplay_path(const char *path_utf8, VrfkitBuffer *out);

/* Viewer JSON or binary gzip. Use 0 for all distinct timestamps or 1 to
 * 1000 Hz for sampled output. The default reader rate is 12 Hz. */
VrfkitStatus vrfkit_vrfview_path(const char *path_utf8, uint16_t sample_hz,
                                bool gzip, VrfkitBuffer *out);

/* A NULL pointer or zero length does nothing. Otherwise pass the original
 * pair by value exactly once to the same library instance. The caller's
 * copy becomes stale. Never access the bytes during or after release,
 * modify the pair before release, or free with the host allocator. */
void vrfkit_buffer_free(VrfkitBuffer buf);

#ifdef __cplusplus
}
#endif

/* Additive ABI 1 extension. Distribute both headers together. */
#include "vrfkit_bytes.h"

#endif /* VRFKIT_H */

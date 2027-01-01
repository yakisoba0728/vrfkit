#ifndef VRFKIT_BYTES_H
#define VRFKIT_BYTES_H

#include "vrfkit.h"

#ifdef __cplusplus
extern "C" {
#endif

#define VRFKIT_MAX_INPUT_BYTES (256u * 1024u * 1024u)

/*
 * The in-memory readers accept the same options and return the same reports,
 * statuses and owned VrfkitBuffer outputs as their path counterparts.
 * Pass a non-NULL data pointer, even for zero length. NULL data or out
 * returns VRFKIT_STATUS_NULL_POINTER. Lengths above VRFKIT_MAX_INPUT_BYTES
 * return VRFKIT_STATUS_REPLAY before data is read. Empty input is a malformed
 * replay. These limits apply only to input buffers.
 *
 * For accepted lengths keep len initialized bytes in a single allocation
 * readable, unchanged and separate from out until return. No input pointer
 * is retained. Release each successful output with vrfkit_buffer_free.
 */
VrfkitStatus vrfkit_inspect_bytes(const uint8_t *data, size_t len,
                                 bool redact_identifiers, VrfkitBuffer *out);
VrfkitStatus vrfkit_validate_bytes(const uint8_t *data, size_t len,
                                  VrfkitBuffer *out);
VrfkitStatus vrfkit_gameplay_bytes(const uint8_t *data, size_t len,
                                  VrfkitBuffer *out);
VrfkitStatus vrfkit_vrfview_bytes(const uint8_t *data, size_t len,
                                 uint16_t sample_hz, bool gzip, VrfkitBuffer *out);

#ifdef __cplusplus
}
#endif

#endif /* VRFKIT_BYTES_H */

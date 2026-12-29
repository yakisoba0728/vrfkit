#include "vrfkit.h"
#include <assert.h>
#include <string.h>

int main(void) {
    VrfkitBuffer out;
    const char invalid_utf8[] = {(char)0xff, 0};

    assert(vrfkit_abi_version() == VRFKIT_ABI_VERSION);
    assert(vrfkit_version(NULL) == VRFKIT_STATUS_NULL_POINTER);
    assert(vrfkit_version(&out) == VRFKIT_STATUS_OK);
    assert(out.ptr && out.len && memchr(out.ptr, '.', out.len));
    vrfkit_buffer_free(out);

    assert(vrfkit_inspect_path(NULL, true, &out) == VRFKIT_STATUS_NULL_POINTER);
    assert(!out.ptr && !out.len);
    vrfkit_buffer_free(out);
    assert(vrfkit_validate_path(invalid_utf8, &out) == VRFKIT_STATUS_INVALID_UTF8);
    assert(vrfkit_gameplay_path(NULL, &out) == VRFKIT_STATUS_NULL_POINTER);
    assert(vrfkit_vrfview_path("unused", 1001, false, &out) == VRFKIT_STATUS_INVALID_RATE);
    assert(!out.ptr && !out.len);
    assert(strcmp(vrfkit_status_message(VRFKIT_STATUS_INTERNAL_PANIC), "internal panic") == 0);
    assert(strcmp(vrfkit_status_message(UINT32_MAX), "unknown status") == 0);
    return 0;
}
